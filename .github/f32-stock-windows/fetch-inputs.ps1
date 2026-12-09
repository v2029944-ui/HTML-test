param(
    [Parameter(Mandatory=$true)][string]$InputDir,
    [Parameter(Mandatory=$true)][ValidatePattern('^[1-9][0-9]+$')][string]$SignedRunId
)
$ErrorActionPreference = 'Stop'
$repo = 'v2029944-ui/HTML-test'
$repoId = 1456834275
$head = '7b1ab1d83a78fb492cb8bd14796047c5fb365cf0'
$version = '1.13.18'
$artifactName = 'Tauri-signed-Windows'
$installerName = 'Analiz-rabot-Tauri-Windows-x64-setup.exe'

function Read-GitHub([string]$Endpoint) {
    $raw = gh api --hostname github.com $Endpoint
    if ($LASTEXITCODE -ne 0) { throw "GitHub metadata lookup failed: $Endpoint" }
    return ($raw -join [Environment]::NewLine) | ConvertFrom-Json
}
if ((Read-GitHub "repos/$repo/git/ref/heads/main").object.sha -cne $head) {
    throw 'The current main commit differs from the signed candidate.'
}
$workflow = Read-GitHub "repos/$repo/actions/workflows/tauri-signed-release.yml"
$runPath = "repos/$repo/actions/runs/$SignedRunId"
$run = Read-GitHub $runPath
if ($run.id -ne $SignedRunId -or $run.workflow_id -ne $workflow.id -or
    $run.path -cne '.github/workflows/tauri-signed-release.yml' -or $run.event -ne 'workflow_dispatch' -or
    $run.run_attempt -ne 1 -or $run.repository.id -ne $repoId -or $run.head_repository.id -ne $repoId -or
    $run.head_branch -cne 'main' -or
    $run.head_sha -cne $head -or $run.status -ne 'completed' -or $run.conclusion -ne 'success') {
    throw 'Unexpected source run or workflow.'
}
$jobs = Read-GitHub "$runPath/attempts/1/jobs?per_page=100"
$signing = @($jobs.jobs | Where-Object { $_.name -ceq 'build-and-publish' -and $_.head_sha -ceq $head -and $_.conclusion -ceq 'success' })
if ($signing.Count -ne 1) { throw 'Signed release job was not successful.' }
foreach ($name in @('Sign release with the existing key', 'Verify the signed installer and update manifest',
                    'Install and launch the signed Windows installer', 'Retain signed artifacts')) {
    if (@($signing[0].steps | Where-Object { $_.name -ceq $name -and $_.conclusion -ceq 'success' }).Count -ne 1) {
        throw "Expected a successful signing step: $name"
    }
}
$retained = $signing[0].steps | Where-Object { $_.name -ceq 'Retain signed artifacts' }
$bundles = @((Read-GitHub "$runPath/artifacts?name=$artifactName").artifacts)
if ($bundles.Count -ne 1) { throw 'Expected exactly one retained signed archive.' }
$bundle = $bundles[0]
if ($bundle.name -cne $artifactName -or $bundle.expired -or
    [DateTimeOffset]::Parse($bundle.expires_at) -le [DateTimeOffset]::UtcNow -or
    $bundle.size_in_bytes -le 0 -or $bundle.size_in_bytes -gt 25000000 -or
    $bundle.digest -cnotmatch '^sha256:[a-f0-9]{64}$' -or
    $bundle.workflow_run.id -ne $SignedRunId -or $bundle.workflow_run.repository_id -ne $repoId -or
    $bundle.workflow_run.head_repository_id -ne $repoId -or $bundle.workflow_run.head_sha -cne $head -or
    $bundle.workflow_run.head_branch -cne 'main' -or
    [DateTimeOffset]::Parse($bundle.created_at) -lt [DateTimeOffset]::Parse($retained.started_at) -or
    [DateTimeOffset]::Parse($bundle.created_at) -gt [DateTimeOffset]::Parse($retained.completed_at)) {
    throw 'Unexpected or expired installer artifact.'
}
$artifactId = $bundle.id
$zipDigest = $bundle.digest.Substring(7)
if (Test-Path -LiteralPath $InputDir) { throw 'Expected a new inputs directory.' }
New-Item -ItemType Directory -Path $InputDir | Out-Null
$candidate = (New-Item -ItemType Directory -Path (Join-Path $InputDir 'signed')).FullName
$zip = Join-Path $InputDir 'signed.zip'
# curl does not forward the authorization header on a cross-host redirect.
curl.exe --fail --silent --show-error --location --max-time 120 --proto '=https' --proto-redir '=https' -H "Authorization: Bearer $env:GH_TOKEN" -o $zip "https://api.github.com/repos/$repo/actions/artifacts/$artifactId/zip"
if ($LASTEXITCODE -ne 0) { throw 'Could not fetch the pinned Actions archive.' }
if ((Get-Item -LiteralPath $zip).Length -ne $bundle.size_in_bytes -or
    (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $zipDigest) {
    throw 'Downloaded Actions archive differs from the pinned archive.'
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    foreach ($name in @($installerName, "$installerName.sig", 'tauri-latest.json')) {
        $entries = @($archive.Entries | Where-Object { $_.FullName -ceq "release/tauri-v$version/$name" })
        if ($entries.Count -ne 1 -or $entries[0].Length -le 0 -or $entries[0].Length -gt 20000000) {
            throw "Missing or invalid signed bundle entry: $name"
        }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entries[0], (Join-Path $candidate $name))
    }
} finally { $archive.Dispose() }
$releaseUrl = "https://github.com/$repo/releases/download/tauri-v1.13.17/Analiz-rabot-Tauri-Windows-x64-setup.exe"
foreach ($suffix in @('', '.sig')) {
    curl.exe --fail --silent --show-error --location --max-time 120 --proto '=https' --proto-redir '=https' -o (Join-Path $InputDir ('stable.exe' + $suffix)) ($releaseUrl + $suffix)
    if ($LASTEXITCODE -ne 0) { throw 'Could not fetch the published installer and signature.' }
}
$hash = (Get-FileHash -LiteralPath (Join-Path $candidate $installerName) -Algorithm SHA256).Hash.ToLowerInvariant()
$metadata = [ordered]@{
    sourceRun=$SignedRunId; sourceHead=$head; workflowId=$workflow.id; version=$version
    artifactId=$artifactId; artifactName=$artifactName; zipSha256=$zipDigest; setupSha256=$hash
}
$metadata | ConvertTo-Json -Compress | Set-Content -LiteralPath (Join-Path $InputDir 'sources.json') -Encoding UTF8
$metadata | ConvertTo-Json -Compress | Write-Host
