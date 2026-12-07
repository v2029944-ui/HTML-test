# Local Windows PowerShell 5.1 test. Loads only the helper definitions.
param([string]$FixtureParent = $env:TEMP)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT' -or $PSVersionTable.PSEdition -ne 'Desktop') {
    throw 'Run this fixture with Windows PowerShell 5.1'
}

$tokens = $null
$errors = $null
$source = Join-Path $PSScriptRoot 'stock-two-profile-preflight.ps1'
$ast = [Management.Automation.Language.Parser]::ParseFile($source, [ref]$tokens, [ref]$errors)
if ($errors -and $errors.Count -ne 0) { throw 'Preflight has parse errors' }
foreach ($name in @('Require', 'Account-Description', 'LocalPath', 'Preflight-Failure')) {
    $definition = $ast.Find({ param($node)
        $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -ceq $name
    }, $false)
    if ($null -eq $definition) { throw 'Preflight helper is missing' }
    . ([scriptblock]::Create($definition.Extent.Text))
}

$sampleRun = '0123456789abcdef0123456789abcdef'
$sampleA = Account-Description $sampleRun 'A'
$sampleB = Account-Description $sampleRun 'B'
$otherRun = Account-Description '1123456789abcdef0123456789abcdef' 'A'
Require ($sampleA -ceq "F32-$sampleRun/A" -and $sampleB -ceq "F32-$sampleRun/B" -and
    $sampleA.Length -le 48 -and $sampleB.Length -le 48 -and $sampleA -cne $otherRun) 'Invalid or ambiguous account ownership description'
Write-Output 'PASS: account descriptions keep the full run GUID and distinct client labels within the platform limit'

$root = Join-Path (LocalPath $FixtureParent) ('f32-path-fixture-' + [guid]::NewGuid().ToString('N'))
$hidden = Join-Path $root 'hidden'
$junction = Join-Path $root 'junction'
$child = Join-Path $hidden 'child'
Require (!(Test-Path -LiteralPath $root)) 'Fixture root already exists'
try {
    $null = [IO.Directory]::CreateDirectory($child)
    $directory = Get-Item -LiteralPath $hidden
    $directory.Attributes = $directory.Attributes -bor [IO.FileAttributes]::Hidden
    Require ((LocalPath $hidden) -ceq $hidden) 'Hidden local directory was not inspected'
    Require ((LocalPath $child) -ceq $child) 'Hidden parent prevented inspecting its child'

    $null = New-Item -Path $junction -ItemType Junction -Target $hidden
    foreach ($path in @($junction, (Join-Path $junction 'child'))) {
        $denied = $false
        try { $null = LocalPath $path }
        catch { $denied = $_.Exception.Message -ceq 'Reparse point in a test path' }
        Require $denied 'LocalPath accepted a junction or its descendant'
    }

    try { throw [IO.IOException]::new('synthetic path and credential hint', 12345) }
    catch { $failure = Preflight-Failure 'programdata-item' $_ }
    $json = $failure | ConvertTo-Json -Compress
    Require ($failure.type -ceq 'IOException' -and $failure.hresult -eq 12345 -and
        $failure.checkpoint -ceq 'programdata-item' -and $json -cnotmatch 'credential hint') 'Failure record exposed error text or lost its identity'
    Write-Output 'PASS: hidden path, hidden ancestor, junction and descendant rejection, sanitized failure'
} finally {
    if ([IO.Directory]::Exists($junction)) { [IO.Directory]::Delete($junction) }
    foreach ($path in @($child, $hidden, $root)) {
        if ([IO.Directory]::Exists($path)) { [IO.Directory]::Delete($path) }
    }
}
