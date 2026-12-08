[CmdletBinding()]
param()
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-Proof([string]$Name, $Proof) {
    $target = Join-Path $PSScriptRoot $Name
    $temporary = $target + '.tmp'
    [IO.File]::WriteAllText($temporary, ($Proof | ConvertTo-Json -Compress))
    [IO.File]::Move($temporary, $target)
}

$child = $null
$proof = [ordered]@{ stage = 'controller'; status = 'BLOCKED'; system = $false }
try {
    $caller = [Security.Principal.WindowsIdentity]::GetCurrent()
    try { $proof.system = $caller.User.Value -ceq 'S-1-5-18' }
    finally { $caller.Dispose() }
    $root = Split-Path -Parent $PSScriptRoot
    $brokerName = Split-Path -Leaf $PSScriptRoot
    if (!$proof.system -or $root -cnotmatch '^[A-Za-z]:\\ProgramData\\f32-preflight-[0-9a-f]{32}$' -or
        $brokerName -cnotmatch '^broker-[AB]-[A-Za-z]+$') { throw 'Unexpected system task environment' }
    $list = @((Get-Acl -LiteralPath $PSScriptRoot).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]))
    if (@($list | Where-Object { !$_.IsInherited -and $_.AccessControlType -eq 'Allow' }).Count -ne 2 -or
        $list.Count -ne 2 -or 'S-1-5-18' -notin @($list | ForEach-Object { $_.IdentityReference.Value })) {
        throw 'Unexpected broker directory ACL'
    }
    $proof.stage = 'request'
    $request = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'request.json')) | ConvertFrom-Json
    $role = ($brokerName -split '-')[1]
    if ($request.sid -cnotmatch '^S-1-5-21(-[0-9]+){4}$' -or $request.name -cnotmatch '^f32[0-9a-f]{16}$' -or
        $request.desktop -cne 'WinSta0\Default' -or [int]$request.session -le 0 -or
        $request.phase -cnotmatch '^(Probe|Install|Seed|Activate|InitialAB|HoldB|AdvanceA|PruneA|ResumeB|ColdB|MissingControlB|AfterControlB|WrongUncB|WriteRecoveredA|ReturnLegacy|PersonalSeed|PersonalActivate|PersonalAB|PersonalRestore|PersonalVerify)$' -or
        $brokerName -cne "broker-$role-$($request.phase)" -or
        [int]$request.caller -le 0 -or [long]$request.token -le 0) { throw 'Unexpected window probe request' }
    $account = Get-LocalUser -SID ([Security.Principal.SecurityIdentifier]::new($request.sid))
    $expectedDescription = 'F32-' + $root.Substring($root.Length - 32) + '/' + $role
    if ($account.Name -cne $request.name -or $account.Description -cne $expectedDescription) { throw 'Unexpected temporary account' }

    $input = Join-Path $root 'input'
    if ($request.phase -ceq 'Probe') {
        $worker = Join-Path $input 'window-probe.exe'
        $receipt = Join-Path (Join-Path $root $request.sid) 'window-stage.txt'
        $command = '"{0}" "{1}" --profile-folders' -f $worker, $receipt
    } else {
        $worker = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
        $script = Join-Path $input 'stock-worker.ps1'
        $config = Join-Path $input "$($request.sid)-$($request.phase).json"
        $command = '"{0}" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -STA -File "{1}" -ClientConfig "{2}"' -f $worker, $script, $config
    }
    $proof.stage = 'compile-launcher'
    Add-Type -Path (Join-Path $PSScriptRoot 'native.cs')
    $proof.stage = 'create-process'
    $child = [F32Native]::StartAsUser($request.caller, $request.token, $request.sid, $request.name,
        $request.session, $request.desktop, $worker, $command, $input)
    Write-Proof 'ready.json' ([ordered]@{ pid = $child.Pid; system = $true })

    $proof.stage = 'attach'
    $await = [Diagnostics.Stopwatch]::StartNew()
    $acknowledgment = Join-Path $PSScriptRoot 'attached'
    while (!(Test-Path -LiteralPath $acknowledgment -PathType Leaf)) {
        if ($await.Elapsed.TotalSeconds -ge 15) { throw 'Controller did not attach to the suspended window probe' }
        Start-Sleep -Milliseconds 100
    }
    $proof.stage = 'resume'
    $child.Resume()
    $proof.stage = 'exit'
    $proof.exitCode = if ($request.phase -ceq 'Probe') { $child.Wait() } else { $child.WaitStock() }
    if ($proof.exitCode -lt 0) { throw 'The window probe did not exit' }
    $proof.status = 'EXITED'
} catch {
    $cause = $_.Exception.InnerException
    $proof.type = $_.Exception.GetType().Name
    if ($cause -is [ComponentModel.Win32Exception]) {
        $proof.nativeCode = $cause.NativeErrorCode
        $proof.nativeApi = [string]$cause.Data['F32Api']
    }
    if ($cause -and $cause.Data['F32Check']) { $proof.tokenCheck = [string]$cause.Data['F32Check'] }
} finally {
    $proof.cleaned = $true
    if ($child) {
        try { $child.Dispose() }
        catch {
            $proof.cleaned = $false
            $cause = $_.Exception.InnerException
            if ($cause -is [ComponentModel.Win32Exception]) { $proof.cleanupNativeCode = $cause.NativeErrorCode }
        }
    }
    Write-Proof 'done.json' $proof
}
