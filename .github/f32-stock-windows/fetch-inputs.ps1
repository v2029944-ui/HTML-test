param([Parameter(Mandatory=$true)][string]$InputDir)
$ErrorActionPreference = 'Stop'
$repo = 'v2029944-ui/HTML-test'
$repoId = 1456834275
$runId = 47764968232
$workflowId = 420138938
$head = '6099770120afa889ce081089639ddb30668f5485'
$base = 'eee5b08ea53429c0e904bfc0994e165683aa0a0b'
$artifactId = 16037438550
$artifactName = 'Tauri-Windows-experimental'
$zipDigest = '5cfa1c3e990dbbe16fef359b119f3a614ac2729bc0a0acd39902cec50b108eef'
$zipSize = 8206686

function Read-GitHub([string]$Endpoint) {
    $raw = gh api --hostname github.com $Endpoint
    if ($LASTEXITCODE -ne 0) { throw "GitHub metadata lookup failed: $Endpoint" }
    return ($raw -join [Environment]::NewLine) | ConvertFrom-Json
}
$run = Read-GitHub "repos/$repo/actions/runs/$runId"
if ($run.id -ne $runId -or $run.workflow_id -ne $workflowId -or
    $run.path -cne '.github/workflows/tauri-windows.yml' -or $run.event -ne 'pull_request' -or
    $run.run_attempt -ne 1 -or $run.repository.id -ne $repoId -or $run.head_repository.id -ne $repoId -or
    $run.head_branch -cne 'test/f32-explicit-personal-archive-ci' -or
    $run.head_sha -cne $head -or $run.status -ne 'completed' -or $run.conclusion -ne 'success') {
    throw 'Unexpected source run or workflow.'
}
$sourcePR = @($run.pull_requests | Where-Object { $_.number -eq 461 -and $_.head.sha -ceq $head -and $_.base.sha -ceq $base })
if ($sourcePR.Count -ne 1) { throw 'Unexpected historical #461 head or base.' }
$bundle = Read-GitHub "repos/$repo/actions/artifacts/$artifactId"
if ($bundle.id -ne $artifactId -or $bundle.name -cne $artifactName -or $bundle.expired -or
    [DateTimeOffset]::Parse($bundle.expires_at) -le [DateTimeOffset]::UtcNow -or
    $bundle.size_in_bytes -ne $zipSize -or $bundle.digest -cne "sha256:$zipDigest" -or
    $bundle.workflow_run.id -ne $runId -or $bundle.workflow_run.repository_id -ne $repoId -or
    $bundle.workflow_run.head_repository_id -ne $repoId -or $bundle.workflow_run.head_sha -cne $head) {
    throw 'Unexpected or expired installer artifact.'
}
if (Test-Path -LiteralPath $InputDir) { throw 'Expected a new inputs directory.' }
New-Item -ItemType Directory -Path $InputDir | Out-Null
$zip = Join-Path $InputDir 'ordinary.zip'
# curl does not forward the authorization header on a cross-host redirect.
curl.exe --fail --silent --show-error --location --max-time 120 --proto '=https' --proto-redir '=https' -H "Authorization: Bearer $env:GH_TOKEN" -o $zip "https://api.github.com/repos/$repo/actions/artifacts/$artifactId/zip"
if ($LASTEXITCODE -ne 0) { throw 'Could not fetch the pinned Actions archive.' }
if ((Get-Item -LiteralPath $zip).Length -ne $zipSize -or
    (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $zipDigest) {
    throw 'Downloaded Actions archive differs from the pinned archive.'
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    if ($archive.Entries.Count -ne 1 -or $archive.Entries[0].FullName -cne 'setup.exe' -or
        $archive.Entries[0].Length -le 0 -or $archive.Entries[0].Length -gt 20000000) {
        throw 'Expected only the ordinary setup.exe in the ZIP.'
    }
    [IO.Compression.ZipFileExtensions]::ExtractToFile($archive.Entries[0], (Join-Path $InputDir 'setup.exe'))
} finally { $archive.Dispose() }
$releaseUrl = "https://github.com/$repo/releases/download/tauri-v1.13.16/Analiz-rabot-Tauri-Windows-x64-setup.exe"
foreach ($suffix in @('', '.sig')) {
    curl.exe --fail --silent --show-error --location --max-time 120 --proto '=https' --proto-redir '=https' -o (Join-Path $InputDir ('stable.exe' + $suffix)) ($releaseUrl + $suffix)
    if ($LASTEXITCODE -ne 0) { throw 'Could not fetch the published installer and signature.' }
}
$hash = (Get-FileHash -LiteralPath (Join-Path $InputDir 'setup.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
$metadata = [ordered]@{
    sourceRun=$runId; sourceHead=$head; sourcePRBase=$base; workflowId=$workflowId
    artifactId=$artifactId; artifactName=$artifactName; zipSha256=$zipDigest; setupSha256=$hash
}
$metadata | ConvertTo-Json -Compress | Set-Content -LiteralPath (Join-Path $InputDir 'sources.json') -Encoding UTF8
$metadata | ConvertTo-Json -Compress | Write-Host
