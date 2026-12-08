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
        $artifact.size_in_bytes -eq 8443975 -and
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
    $http.MaxResponseContentBufferSize = 8443975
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
    Require ($bytes.Length -eq 8443975 -and (Hash $zipPath) -ceq $ArchiveSha256) 'Downloaded archive size or SHA-256 mismatch'
    $summary.checkpoint = 'archive-entry'
    $zip = [IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        Require ($zip.Entries.Count -eq 1 -and $zip.Entries[0].FullName -ceq 'setup.exe' -and
            $zip.Entries[0].Length -gt 0 -and $zip.Entries[0].Length -le 16MB) 'Unexpected artifact archive entries or installer size'
        [IO.Compression.ZipFileExtensions]::ExtractToFile($zip.Entries[0], (Join-Path $Destination 'setup.exe'))
    } finally { $zip.Dispose() }
    $summary.checkpoint = 'installer-hash'
    Require ((Hash (Join-Path $Destination 'setup.exe')) -ceq $SetupSha256) 'Downloaded NSIS SHA-256 mismatch'
    Remove-Item -LiteralPath $zipPath
}
