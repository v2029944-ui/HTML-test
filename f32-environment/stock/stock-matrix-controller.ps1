function Invoke-MatrixController([string]$StockScope, [string]$ExpectedResult) {
    $summary.matrix = [ordered]@{ status='BLOCKED'; checkpoint='prepare'; phases=@() }
    $matrix = $summary.matrix
    $summary.stage = 'stock-matrix'
    $matrixBudget = [Diagnostics.Stopwatch]::StartNew()
    try {
        $active = Join-Path $shareDirectory "f32-$runKey\active"
        Require (!(Test-Path -LiteralPath $active)) 'Unexpected active synthetic folder'
        $null = [IO.Directory]::CreateDirectory($active)
        $shared = "$unc\f32-$runKey\active"
        $ev = Join-Path $root 'evidence'
        Private-Directory $ev
        $python = (Get-Command python.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
        $adapter = Join-Path $inputDir 'stock-matrix-observer.py'
        $bookDir = Join-Path $inputDir 'books'
        $scratchTemp = Join-Path $root 'observer-temp'
        Private-Directory $scratchTemp
        $priorTemp, $priorTmp = $env:TEMP, $env:TMP
        $env:TEMP = $scratchTemp
        $env:TMP = $scratchTemp

        function Invoke-SnapshotObserver([string]$Script, [string]$Stage, [string[]]$Arguments) {
            $matrix.checkpoint = "observer-$Stage"
            $log = Join-Path $ev "$Stage.log"
            $ErrorActionPreference = 'Continue'
            $receipt = @(& $python -B $Script $Stage $root $runKey @Arguments 2> $log)
            if ($LASTEXITCODE -ne 0) {
                $matrix.observerFailed = $Stage
                $matrix.observerExitCode = $LASTEXITCODE
                if ($receipt.Count -eq 1 -and $receipt[0] -cmatch '^\{"type":') {
                    $matrix.observerError = $receipt[0] | ConvertFrom-Json
                } elseif (Test-Path -LiteralPath $log -PathType Leaf) {
                    $matrix.observerError = @(Get-Content -LiteralPath $log -Tail 16 | Where-Object {
                        $_ -cmatch '^\s*(RuntimeError|AssertionError|ValueError|sqlite3\.[A-Za-z]+): [A-Za-z0-9 ,._()+-]{1,140}\s*$'
                    } | Select-Object -Last 1)
                }
                throw 'Snapshot observer rejected the evidence'
            }
            [IO.File]::ReadAllText((LocalPath (Join-Path $ev "$Stage.json"))) | ConvertFrom-Json
        }
        function Run-Observer([string]$Stage, [string[]]$Extra = @()) {
            Invoke-SnapshotObserver $adapter $Stage (@($a.exeHash) + $Extra)
        }
        function Workbook([string]$Name, [int]$Day, [string]$Source = '', [bool]$Warning = $false, [bool]$Replace = $false,
            [Nullable[int]]$Combined = $null, [int]$Changed = 1) {
            [ordered]@{ file="$Name.xlsx"; date=('2024-01-{0:00}' -f $Day); source=$Source; warning=$Warning; replace=$Replace
                combined=$Combined; changed=$Changed }
        }
        function Run-Client($Client, $Verified, [string]$Phase, [long]$At, [object[]]$Books = @(), [string]$ActivationBackup = '') {
            $matrix.checkpoint = "ui-$Phase"
            Require ($matrixBudget.Elapsed.TotalMinutes -lt 24) 'Matrix time budget exhausted before the next UI phase'
            Write-Host "Stock profile $($Client.label) / $Phase"
            $config = Join-Path $inputDir "$($Client.sid)-$Phase.json"
            $folders = $verifiedFolders[$Client.sid]
            $image = if ($Verified) { $Verified.image } else { '' }
            $hash = if ($Verified) { $Verified.exeHash } else { '' }
            [ordered]@{ sid=$Client.sid; phase=$Phase; image=$image; installedHash=$hash
                documents=$folders.documents; local=$folders.localAppData
                shared=$shared; head=$At; bookDir=$bookDir; books=@($Books); activationBackup=$ActivationBackup } |
                    ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $config -Encoding UTF8
            $result = Join-Path (Join-Path $root $Client.sid) "$Phase.json"
            $phaseProof = [ordered]@{ phase=$Phase; client=$Client.label; launch=[ordered]@{ mode='temporary-system-task' } }
            $matrix.phases += @($phaseProof)
            try {
                $phaseProof.station = $desktopAccess.PrepareStation($Client.sid)
                Require (($phaseProof.station.After -band $phaseProof.station.Required) -eq $phaseProof.station.Required) 'Temporary logon lacks the station access'
                $phaseProof.desktop = $desktopAccess.PrepareDesktop($Client.sid)
                Require (($phaseProof.desktop.After -band $phaseProof.desktop.Required) -eq $phaseProof.desktop.Required) 'Temporary logon lacks the desktop access'
                $phaseProof.sessionObjects = $desktopAccess.PrepareSessionObjects($Client.sid)
                Require (($phaseProof.sessionObjects.After -band $phaseProof.sessionObjects.Required) -eq $phaseProof.sessionObjects.Required) 'Temporary logon lacks the session namespace access'
                $phaseProof.exitCode = Invoke-SystemWindow $Client ($desktopAccess.ClientTokenHandle($Client.sid)) $session 'WinSta0\Default' $phaseProof $Phase
            } finally {
                try {
                    if (Test-Path -LiteralPath $result -PathType Leaf) {
                        $phaseProof.witness = [IO.File]::ReadAllText((LocalPath $result)) | ConvertFrom-Json
                    }
                } finally {
                    try {
                        $desktopAccess.RestoreSessionObjects()
                        $phaseProof.sessionObjectsRestored = $true
                    } finally {
                        try { $desktopAccess.LeaveProbeDesktop() }
                        finally { $desktopAccess.RestoreProbeStation() }
                    }
                }
            }
            Require ($phaseProof.Contains('witness')) 'No stock UI witness'
            $witness = $phaseProof.witness
            Require ($phaseProof.exitCode -eq 0 -and $phaseProof.launch.taskRemoved -and $witness.status -ceq 'OBSERVED' -and
                $witness.phase -ceq $Phase -and $witness.sid -ceq $Client.sid -and $witness.appClosed) 'A stock UI phase did not complete or close'
            if ($Verified) { Require ($witness.exeHash -ceq $hash) 'The stock worker used a different binary' }
            $witness
        }

        function Read-Personal([string]$Stage) {
            Invoke-SnapshotObserver (Join-Path $inputDir 'stock-personal-observer.py') $Stage @($verifiedFolders[$sids[0]].documents)
        }

        $fixtures = Join-Path $inputDir 'observe_recovery.py'
        & $python -B $fixtures fixtures $bookDir 'СМУ16'
        Require ($LASTEXITCODE -eq 0 -and @(Get-ChildItem -LiteralPath $bookDir -File -Filter '*.xlsx').Count -eq 10) 'Fixture generation failed'
        $matrix.checkpoint = 'webview2-session-namespace'
        $matrix.controllerMutexCreate = [F32Native]::SessionMutexCreationStatus()
        Require ($matrix.controllerMutexCreate -eq 0) 'Controller cannot create a session-local mutex'
        $desktopAccess.OpenSessionObjects()
        $a = Run-Client $created[0] $null 'Install' 0
        $b = Run-Client $created[1] $null 'Install' 0
        Require ($a.version -ceq $b.version -and $a.exeHash -ceq $b.exeHash -and $a.installerHash -ceq $b.installerHash) 'Temporary profiles installed different binaries'
        $matrix.installed = [ordered]@{ version=$a.version; exeHash=$a.exeHash; installerHash=$a.installerHash }

        $first = @((Workbook 'A-before-Jan06' 6 'Источник А' $true -Combined 100),
                   (Workbook 'B-Jan06' 6 'Источник Б' $true -Combined 160),
                   (Workbook 'A-Jan06' 6 'Источник А' $true $true -Combined 190),
                   (Workbook 'A-Jan06' 6 'Источник А' $true -Combined 190 -Changed 0))
        if ($StockScope -ceq 'Full') {
            $null = Run-Client $created[0] $a 'PersonalSeed' 0 @((Workbook 'legacy-Jan05' 5))
            $legacyPersonal = Read-Personal 'personal-v4'
            $null = Run-Client $created[0] $a 'PersonalActivate' 0
            $null = Run-Client $created[0] $a 'PersonalAB' 0 $first
            $personal = Read-Personal 'personal-v6'
            $null = Run-Client $created[0] $a 'PersonalRestore' 0
            $null = Run-Client $created[0] $a 'PersonalVerify' 0
            $returned = Read-Personal 'personal-return'
            $matrix.personal = [ordered]@{ initial=$legacyPersonal.live.schema; active=$personal.live.schema
                returned=$returned.live.schema; total=$personal.total; retained=$returned.retained }
        }

        $null = Run-Client $created[0] $a 'Seed' 0 @((Workbook 'legacy-Jan05' 5))
        $legacy = Run-Observer 'before-activation'
        $activation = Run-Client $created[0] $a 'Activate' $legacy.origin.head
        $after = Run-Observer 'activated' @('--backup', $activation.backup, '--backup-dir', $activation.backupRoot,
            '--reviewed-generation', [string]$activation.reviewed.generation, '--reviewed-revision', [string]$activation.reviewed.revision,
            '--reviewed-digest', $activation.reviewed.digest)
        $matrix.activation = [ordered]@{ oldHead=$legacy.origin.head; newHead=$after.origin.head
            reviewed=$activation.reviewed; backup=$after.backup }
        $initial = $first + @((Workbook 'B-Jan07' 7 'Источник Б' $true), (Workbook 'A-Jan08' 8 'Источник А'))
        $null = Run-Client $created[0] $a 'InitialAB' $after.origin.head $initial
        $baseline = Run-Observer 'b-offline'
        Require ($baseline.origin.head -eq $after.origin.head + 5) 'Expected one publication per initial import or replacement'
        $returnHead = $baseline.origin.head
        $returnReceipt = 'b-offline'
        if ($StockScope -cne 'Return') {
            $null = Run-Client $created[1] $b 'HoldB' $baseline.origin.head
            $null = Run-Observer 'b-held'
            $extra = @((Workbook 'B-Jan09' 9 'Источник Б'), (Workbook 'B-Jan10' 10 'Источник Б'), (Workbook 'B-Jan11' 11 'Источник Б'))
            $null = Run-Client $created[0] $a 'AdvanceA' $baseline.origin.head $extra
            $before = Run-Observer 'before-prune'
            $null = Run-Client $created[0] $a 'PruneA' $before.origin.head
            $pruned = Run-Observer 'pruned'
            $matrix.prune = [ordered]@{ keptHead=$pruned.origin.head; removed=@($pruned.removed); bReference=$pruned.bReference }
            $null = Run-Client $created[1] $b 'ResumeB' $pruned.origin.head
            $null = Run-Observer 'b-resumed'
            $matrix.checkpoint = 'no-local-pending-before-offline-restore'
            foreach ($sid in $sids) {
                Assert-QuietCache (Join-Path $verifiedFolders[$sid].localAppData 'local.analiz.rabot.tauri\shared-runtime')
            }
            $null = Run-Observer 'restore'
            $cold = Run-Client $created[1] $b 'ColdB' $pruned.origin.head
            Require $cold.cleanCheckout 'B cold checkout was not proven'
            $recovered = Run-Observer 'cold-resumed'
            $matrix.recovery = [ordered]@{ head=$recovered.origin.head; totals=$recovered.ab; warning=$recovered.warningB
                originalSnapshotHashes=$recovered.origin.generations; exactSyntheticUnc=$shared }

            try {
                $null = Run-Observer 'hide-control'
                $missing = Run-Client $created[1] $b 'MissingControlB' $pruned.origin.head
            } finally {
                if (Test-Path -LiteralPath (Join-Path $ev 'parked-retention-control') -PathType Leaf) {
                    $null = Run-Observer 'restore-control'
                }
            }
            $accepted = Run-Client $created[1] $b 'AfterControlB' $pruned.origin.head
            Require ($missing.cleanCheckout -and $accepted.cleanCheckout) 'Control record check did not start with empty client caches'
            $null = Run-Observer 'after-control'

            $null = Run-Observer 'copy-wrong-unc'
            $wrong = Run-Client $created[1] $b 'WrongUncB' $pruned.origin.head
            Require $wrong.cleanCheckout 'The other UNC was tried with a reused client cache'
            $null = Run-Observer 'check-wrong-unc'
            $matrix.recovery.controlRefusal = $missing.refusal
            $matrix.recovery.otherUncRefusal = $wrong.refusal

            # Read-only recovery deliberately omits the lock. The app creates it on a normal publication.
            $null = Run-Client $created[0] $a 'WriteRecoveredA' $pruned.origin.head @((Workbook 'A-Jan12' 12 'Источник А'))
            $resumed = Run-Observer 'recovery-write'
            $matrix.recovery.firstWrite = [ordered]@{ head=$resumed.origin.head; publicationLock=$resumed.publicationLock }
            $returnHead = $resumed.origin.head
            $returnReceipt = 'recovery-write'
        }

        $destination = Join-Path (Split-Path -Parent $active) 'returned-v4'
        Require (!(Test-Path -LiteralPath $destination)) 'The v4 return folder already exists'
        $null = [IO.Directory]::CreateDirectory($destination)
        $return = Run-Client $created[0] $a 'ReturnLegacy' $returnHead -ActivationBackup $activation.backup
        $returned = Run-Observer 'returned-v4' @('--v6-archive', $return.v6Archive, '--return-source-receipt', $returnReceipt)
        $matrix.returned = $returned.returned
        $matrix.status = $ExpectedResult
        $matrix.checkpoint = if ($StockScope -ceq 'Return') { 'shared-return-finished' } else { 'shared-recovery-finished' }
    } catch {
        $matrix.failureType = $_.Exception.GetType().Name
        $matrix.failureLine = $_.InvocationInfo.ScriptLineNumber
        if ($_.Exception.InnerException -is [ComponentModel.Win32Exception]) {
            $matrix.failureNativeCode = $_.Exception.InnerException.NativeErrorCode
            $matrix.failureNativeApi = [string]$_.Exception.InnerException.Data['F32Api']
        }
    } finally {
        if (Test-Path Variable:priorTemp) { $env:TEMP = $priorTemp; $env:TMP = $priorTmp }
    }
}
