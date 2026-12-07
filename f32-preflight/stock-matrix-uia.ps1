# Functions only. Invoked by the guarded stock preflight under one of its own SIDs.
function Uia-Pattern($Node, $Pattern, [string]$Why) {
    $found = $null
    Require ($Node.TryGetCurrentPattern($Pattern, [ref]$found)) $Why
    $found
}
function Uia-Elements($Root, [string]$Name) {
    $condition = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::NameProperty, $Name)
    @($Root.FindAll([Windows.Automation.TreeScope]::Descendants, $condition))
}
function Uia-Named($Root, [string]$Name, [string]$Role) {
    Wait-Observed {
        $items = @(Uia-Elements $Root $Name | Where-Object {
            $_.Current.ControlType.ProgrammaticName -eq "ControlType.$Role" -and $_.Current.IsEnabled
        })
        Require ($items.Count -le 1) "Ambiguous UIA control: $Name"
        if ($items.Count -eq 1) { $items[0] }
    } "$Role $Name"
}
function Uia-Button($Root, [string]$Name) {
    $item = Uia-Named $Root $Name 'Button'
    Uia-Invoke $item
}
function Uia-Invoke($Item) {
    if ($Item.Current.IsOffscreen) {
        (Uia-Pattern $Item ([Windows.Automation.ScrollItemPattern]::Pattern) 'Control is offscreen and cannot scroll').ScrollIntoView()
    }
    Require (!$Item.Current.IsOffscreen -and $Item.Current.IsEnabled) 'UIA control is not actionable'
    (Uia-Pattern $Item ([Windows.Automation.InvokePattern]::Pattern) 'Control has no InvokePattern').Invoke()
}
function Uia-Names($Root, [int]$Limit = 600) {
    foreach ($item in $Root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)) {
        if ($Limit-- -le 0) { break }
        if (!$item.Current.IsOffscreen -and $item.Current.Name) {
            ([string]$item.Current.Name -replace '[\x00-\x1f]+', ' ').Trim()
        }
    }
}
function Uia-Text($Root, [string]$Pattern, [int]$Seconds = 22) {
    Wait-Observed {
        $seen = @(Uia-Names $Root | Where-Object { $_ -match $Pattern })
        if ($seen.Count) { return $seen[0] }
    } $Pattern $Seconds
}
function Owned-Dialogs($App) {
    $App.Refresh()
    @([Windows.Automation.AutomationElement]::RootElement.FindAll(
        [Windows.Automation.TreeScope]::Children, [Windows.Automation.Condition]::TrueCondition) | Where-Object {
        $_.Current.ProcessId -eq $App.Id -and $_.Current.NativeWindowHandle -and
        [F32Native]::GetWindow([IntPtr]$_.Current.NativeWindowHandle, 4) -eq $App.MainWindowHandle -and
        !$_.Current.IsOffscreen
    })
}
function Matrix-Confirm($App, [string]$Prompt, [bool]$Accept) {
    $dialog = Wait-Observed {
        $items = @(Owned-Dialogs $App | Where-Object {
            (($_.Current.Name + ' ' + ((Uia-Names $_) -join ' ')) -like "*$Prompt*")
        })
        Require ($items.Count -le 1) 'Ambiguous owned confirmation'
        if ($items.Count -eq 1) { $items[0] }
    } $Prompt
    $want = if ($Accept) { '^(OK|ОК|Да|Yes)$' } else { '^(Cancel|Отмена|Нет|No)$' }
    $buttons = @($dialog.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition) |
        Where-Object { $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
            $_.Current.Name -match $want -and $_.Current.IsEnabled -and !$_.Current.IsOffscreen })
    Require ($buttons.Count -eq 1) 'Native confirmation action is absent or ambiguous'
    Uia-Invoke $buttons[0]
}
function Matrix-Picker($App, [string]$Title, [string]$Path, [bool]$Folder) {
    $dialog = Wait-Observed {
        $items = @(Owned-Dialogs $App | Where-Object { $_.Current.Name -ceq $Title })
        Require ($items.Count -le 1) 'Ambiguous native picker'
        if ($items.Count -eq 1) { $items[0] }
    } $Title
    $field = @($dialog.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition) |
        Where-Object { $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and $_.Current.IsEnabled -and
            !$_.Current.IsOffscreen -and ($_.Current.Name -match '^(Имя файла|Имя папки|Папка|File name|Folder name|Folder):?$' -or
            $_.Current.AutomationId -eq '1148') })
    Require ($field.Count -eq 1) 'Native picker has no unique accessible path field'
    $value = Uia-Pattern $field[0] ([Windows.Automation.ValuePattern]::Pattern) 'Native picker path is not writable'
    Require (!$value.Current.IsReadOnly) 'Native picker path is read-only'
    $value.SetValue($Path)
    Require ($value.Current.Value -ceq $Path) 'Native picker did not retain the exact requested path'
    $want = if ($Folder) { '^(Выбор папки|Выбрать папку|Select Folder)$' } else { '^(Открыть|Open)$' }
    $items = @($dialog.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition) |
        Where-Object { $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
            $_.Current.Name -match $want -and $_.Current.IsEnabled -and !$_.Current.IsOffscreen })
    Require ($items.Count -eq 1) 'Native picker has no unique accept action'
    Uia-Invoke $items[0]
}
function Matrix-Choice($Root, [string]$Name, [string]$Option) {
    $combo = Uia-Named $Root $Name 'ComboBox'
    if ($combo.Current.IsOffscreen) {
        (Uia-Pattern $combo ([Windows.Automation.ScrollItemPattern]::Pattern) 'Cannot show choice').ScrollIntoView()
    }
    $expand = Uia-Pattern $combo ([Windows.Automation.ExpandCollapsePattern]::Pattern) 'No accessible combo box expansion'
    $expand.Expand()
    $item = Wait-Observed {
        $items = @(Uia-Elements $combo $Option | Where-Object { $_.Current.IsEnabled })
        Require ($items.Count -le 1) 'Ambiguous choice item'
        if ($items.Count -eq 1) { $items[0] }
    } "$Name / $Option"
    $selection = Uia-Pattern $item ([Windows.Automation.SelectionItemPattern]::Pattern) 'Cannot select an exact choice'
    $selection.Select()
    Require $selection.Current.IsSelected 'Choice selection did not persist'
    if ($expand.Current.ExpandCollapseState -eq [Windows.Automation.ExpandCollapseState]::Expanded) { $expand.Collapse() }
}
function Matrix-Date($Root, [string]$Date) {
    $field = Wait-Observed {
        $items = @(Uia-Elements $Root 'Дата первого дня' | Where-Object {
            $_.Current.IsEnabled -and $_.Current.ControlType.ProgrammaticName -in
                @('ControlType.Edit','ControlType.Group','ControlType.Custom')
        })
        Require ($items.Count -le 1) 'Ambiguous day control'
        if ($items.Count -eq 1) { $items[0] }
    } 'Дата первого дня'
    if ($field.Current.IsOffscreen) {
        (Uia-Pattern $field ([Windows.Automation.ScrollItemPattern]::Pattern) 'Cannot show the day field').ScrollIntoView()
    }
    $pattern = $null
    if ($field.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref]$pattern) -and !$pattern.Current.IsReadOnly) {
        $pattern.SetValue($Date)
        Require ($pattern.Current.Value -ceq $Date) 'The accessible date did not retain the ISO date'
        return
    }
    $segments = @([pscustomobject]@{names='^(день|day)$'; value=[int]$Date.Substring(8,2)},
                  [pscustomobject]@{names='^(месяц|month)$'; value=[int]$Date.Substring(5,2)},
                  [pscustomobject]@{names='^(год|year)$'; value=[int]$Date.Substring(0,4)})
    foreach ($segment in $segments) {
        $items = @($field.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition) |
            Where-Object { $_.Current.Name -match $segment.names -and $_.Current.IsEnabled -and !$_.Current.IsOffscreen })
        Require ($items.Count -eq 1) 'No unique accessible date segment'
        $range = Uia-Pattern $items[0] ([Windows.Automation.RangeValuePattern]::Pattern) 'Date segment not settable through UIA'
        Require (!$range.Current.IsReadOnly) 'Readonly date segment'
        $range.SetValue([double]$segment.value)
        Require ($range.Current.Value -eq $segment.value) 'Date segment did not retain its value'
    }
}
function Matrix-Mark([string]$Checkpoint) {
    $proof.checkpoint = $Checkpoint
    $proof.observedAt = [DateTime]::UtcNow.ToString('o')
    $proof | ConvertTo-Json -Depth 9 | Set-Content -LiteralPath $receipt -Encoding UTF8
}
function Matrix-DatabasePage($Window) {
    $go = @(Uia-Elements $Window 'Управление базами' | Where-Object {
        $_.Current.ControlType.ProgrammaticName -eq 'ControlType.Button' -and $_.Current.IsEnabled
    })
    if ($go.Count -eq 1) { Uia-Invoke $go[0]; return }
    $direct = @(Uia-Elements $Window 'Базы данных' | Where-Object {
        $_.Current.ControlType.ProgrammaticName -eq 'ControlType.Button' -and $_.Current.IsEnabled
    })
    if ($direct.Count -eq 1) { Uia-Invoke $direct[0]; return }
    Uia-Button $Window 'Импорт Excel'
    Uia-Button $Window 'Управление базами'
}
function Matrix-Head($Window, [long]$Generation) {
    Uia-Text $Window "Общая база подключена\s*·\s*версия $Generation(?![0-9])" | Out-Null
}
function Matrix-Connect($App, $Window, [string]$SharePath, [long]$Generation) {
    Matrix-DatabasePage $Window
    Uia-Button $Window 'Подключить общую папку'
    Matrix-Picker $App 'Общая папка команды' $SharePath $true
    Matrix-Head $Window $Generation
}
function Matrix-Import($App, $Window, $Book, [string]$Books) {
    Matrix-Mark ("import-" + $Book.file)
    $bookPath = LocalPath (Join-Path $Books $Book.file)
    Require (IsBelow $bookPath $Books) 'Unexpected workbook'
    # The upload route owns the native picker. If Chromium does not expose the
    # input as an actionable UIA button, stop and retain the observed controls.
    $again = @(Uia-Elements $Window 'Выбрать другой файл' | Where-Object {
        $_.Current.ControlType.ProgrammaticName -eq 'ControlType.Button' -and $_.Current.IsEnabled -and !$_.Current.IsOffscreen
    })
    if ($again.Count -eq 1) { Uia-Invoke $again[0] }
    else {
        Uia-Button $Window 'Импорт Excel'
        $one = @(Uia-Elements $Window 'Один файл' | Where-Object {
            $_.Current.ControlType.ProgrammaticName -eq 'ControlType.Button' -and $_.Current.IsEnabled -and !$_.Current.IsOffscreen
        })
        if ($one.Count -eq 1) { Uia-Invoke $one[0] }
        $file = Wait-Observed {
            $items = @(@('Файл .xlsx','Выберите файл','Выбрать файл Excel…','Выбрать файл') | ForEach-Object {
                Uia-Elements $Window $_ | Where-Object {
                    $_.Current.ControlType.ProgrammaticName -eq 'ControlType.Button' -and $_.Current.IsEnabled
                }
            })
            Require ($items.Count -le 1) 'Ambiguous Excel chooser'
            if ($items.Count -eq 1) { $items[0] }
        } 'stock Excel file input'
        Uia-Invoke $file
    }
    Matrix-Picker $App 'Выберите XLSX для нативного импорта' $bookPath $false
    $null = Uia-Text $Window ([regex]::Escape($Book.file))
    Matrix-Choice $Window 'Тип отчётов' 'Дни'
    $layout = @(Uia-Elements $Window 'Названия повторяются для каждого периода' |
        Where-Object { $_.Current.ControlType.ProgrammaticName -eq 'ControlType.Button' -and $_.Current.IsEnabled })
    if ($layout.Count -eq 1) { Uia-Invoke $layout[0] }
    else { Matrix-Choice $Window 'Формат Excel' 'Обычные отчётные периоды' }
    Matrix-Date $Window $Book.date
    if ($Book.source) { Matrix-Choice $Window 'Источник отчёта' $Book.source }
    Uia-Button $Window 'Проверить Excel'
    $null = Uia-Text $Window 'Проверка завершена|Excel проверен' 45
    $caption = if ($Book.source) { 'Вклад по дням' } else { 'Найденные периоды — ограниченная выборка' }
    $null = Uia-Text $Window ([regex]::Escape($caption))
    $null = Wait-Observed {
        $tables = @($Window.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition) |
            Where-Object { $_.Current.ControlType.ProgrammaticName -in @('ControlType.Table','ControlType.DataGrid') -and
                !$_.Current.IsOffscreen -and ($_.Current.Name -eq $caption -or @(Uia-Elements $_ $Book.date).Count -gt 0) })
        $matching = @($tables | Where-Object { @(Uia-Elements $_ $Book.date).Count -gt 0 })
        Require ($matching.Count -le 1) 'Ambiguous preview tables'
        if ($matching.Count -eq 1) { $matching[0] }
    } ('preview row for ' + $Book.date)
    if ($Book.source) {
        $null = Uia-Text $Window ("Источник:\s*" + [regex]::Escape($Book.source))
        if ($Book.warning) { $null = Uia-Text $Window 'Есть замечания к качеству Excel' }
    }
    Uia-Button $Window 'Сохранить в общую базу'
    Matrix-Confirm $App 'Повторно проверить Excel и атомарно сохранить' $true
    $pattern = if ($Book.source) { 'Источник «' + [regex]::Escape($Book.source) + '»\. Изменено дней:\s*1' }
        else { 'Сохранено отчётов:\s*1' }
    $proof.imports += @(Uia-Text $Window $pattern 65)
    Matrix-Mark ("saved-" + $Book.file)
}
function Matrix-Report($Window) {
    if (!(Uia-Elements $Window 'Список отчётов' | Where-Object { $_.Current.IsEnabled -and !$_.Current.IsOffscreen })) {
        Uia-Button $Window 'Импорт Excel'
    }
    Uia-Button $Window 'Список отчётов'
    $open = Wait-Observed {
        $dates = @(Uia-Elements $Window '6 января 2024')
        $walker = [Windows.Automation.TreeWalker]::ControlViewWalker
        foreach ($date in $dates) {
            $parent = $date
            for ($depth=0; $depth -lt 7 -and $parent; $depth++) {
                $buttons = @(Uia-Elements $parent 'Открыть' | Where-Object {
                    $_.Current.ControlType.ProgrammaticName -eq 'ControlType.Button' -and $_.Current.IsEnabled
                })
                if ($buttons.Count -gt 1) { break }
                if ($buttons.Count -eq 1 -and @((Uia-Names $parent 60) | Where-Object { $_ -match '^190[,.]00$' }).Count) {
                    return $buttons[0]
                }
                $parent = $walker.GetParent($parent)
            }
        }
    } '6 января 2024 / 190 / Открыть'
    Uia-Invoke $open
    $proof.reportWitness = @(
        Uia-Text $Window 'Источники отчёта'
        Uia-Text $Window 'Источник А.{0,65}сумма:\s*130[,.]00'
        Uia-Text $Window 'Источник Б.{0,65}сумма:\s*60[,.]00'
        Uia-Text $Window '^Количество отсутствует$'
    )
}

function Assert-QuietCache([string]$Runtime) {
    $canonical = LocalPath $Runtime
    $cache = LocalPath (Join-Path $canonical 'shared-cache')
    foreach ($child in Get-ChildItem -LiteralPath $cache -Force) {
        Require ($child.PSIsContainer -and $child.Name -cmatch '^[0-9a-f]{64}$') 'Unexpected cache directory'
        $path = LocalPath $child.FullName
        foreach ($leaf in @('pending','pending-admission')) {
            Require (!(Test-Path -LiteralPath (Join-Path $path $leaf))) 'Local pending journal prevents offline recovery'
        }
    }
}
function Invoke-MatrixClient {
    $cfgPath = LocalPath $ClientConfig
    $cfg = Get-Content -LiteralPath $cfgPath -Raw | ConvertFrom-Json
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    Require ($id.Name -match '\\f32[0-9a-f]{16}$' -and $id.User.Value -ceq $cfg.sid -and
        $cfg.phase -cmatch '^(Seed|Activate|InitialAB|HoldB|AdvanceA|PruneA|ResumeB|ColdB)$' -and
        (Split-Path $cfgPath -Leaf) -ceq "$($cfg.sid)-$($cfg.phase).json") 'Unexpected matrix worker identity'
    $root = Split-Path (Split-Path $cfgPath -Parent) -Parent
    Require ((Split-Path $root -Leaf) -match '^f32-preflight-[0-9a-f]{32}$' -and
        (Split-Path $root -Parent) -ieq $env:ProgramData -and
        $cfg.shared -match '^\\\\localhost\\f32-[0-9a-f]{32}\$\\f32-[0-9a-f]{32}\\active$') 'Unexpected synthetic matrix location'
    $receipt = Join-Path (Join-Path $root $cfg.sid) "$($cfg.phase).json"
    Require (!(Test-Path -LiteralPath $receipt)) 'This matrix receipt already exists'
    $proof = [ordered]@{ status = 'BLOCKED'; phase = $cfg.phase; sid = $cfg.sid; imports = @(); appClosed = $false }
    $app = $null
    $window = $null
    try {
        Matrix-Mark 'identity'
        Initialize-Native
        $null = [F32Native]::ActiveDesktop()
        $userToken = ([F32Native]::Inspect($PID))[0]
        Require ($userToken -ceq "$($cfg.sid)|S-1-16-8192" -and
            'S-1-5-32-544' -notin @($id.Groups | ForEach-Object Value) -and
            @(Get-ChildItem Env: | Where-Object Name -Match '^(WEBVIEW2_|ANALIZ_)').Count -eq 0) 'Unexpected matrix worker token or environment'
        $local = LocalPath ([F32Native]::Folder('F1B32785-6FBA-4FCF-9D55-7B8E7F157091', 0))
        $docs = LocalPath ([F32Native]::Folder('FDD39AD0-238F-46AF-ADB4-6C85480369C7', 0))
        $exe = LocalPath $cfg.image
        Require ($local -ieq $cfg.local -and $docs -ieq $cfg.documents -and
            (IsBelow $exe $local) -and (Hash $exe) -ceq $cfg.installedHash) 'Pinned installation or profile changed'
        if ($cfg.phase -eq 'ColdB') {
            Matrix-Mark 'isolate-B-checkout-before-launch'
            # Only this disposable user's exact cache root, never Documents or its SQLite.
            $parent = LocalPath (Join-Path $local 'local.analiz.rabot.tauri')
            Require (IsBelow $parent $local) 'B cache escaped the profile'
            $path = LocalPath (Join-Path $parent 'shared-runtime')
            $park = Join-Path $parent 'shared-runtime-pre-cold'
            Require (!(Test-Path -LiteralPath $park)) 'B cold-cache sibling exists'
            Assert-QuietCache $path
            [IO.Directory]::Move($path, $park)
            Require (!(Test-Path -LiteralPath $path)) 'B runtime cache is not empty'
            $proof.cleanCheckout = $true
        }
        Matrix-Mark 'stock-window'
        Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase
        $app = Start-Process -FilePath $exe -WorkingDirectory (Split-Path $exe -Parent) -PassThru
        $actual = [F32Native]::Inspect($app.Id)
        Require ($actual[0] -ceq $userToken -and (LocalPath $actual[1]) -ieq $exe) 'Matrix process identity differs'
        $proof.pid = $app.Id
        $proof.exeHash = Hash $actual[1]
        $document = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Document)
        $window = Wait-Observed {
            $app.Refresh()
            if ($app.HasExited) { throw 'Stock app exited' }
            if ($app.MainWindowHandle -eq [IntPtr]::Zero) { return }
            $entry = [Windows.Automation.AutomationElement]::FromHandle($app.MainWindowHandle)
            if ($entry.Current.ProcessId -eq $app.Id -and
                $entry.FindFirst([Windows.Automation.TreeScope]::Descendants, $document)) { $entry }
        } 'owned stock WebView2 window'
        Matrix-Mark 'workspace'
        if ($cfg.phase -in @('Seed','HoldB','ColdB')) {
            Matrix-Connect $app $window $cfg.shared $cfg.head
        } else {
            Matrix-DatabasePage $window
            Matrix-Head $window $cfg.head
        }

        switch ($cfg.phase) {
            'Seed' { Matrix-Import $app $window $cfg.books[0] $cfg.bookDir }
            'Activate' {
                Matrix-Mark 'cancel-activation'
                Uia-Button $window 'Включить источники отчётов'
                Matrix-Confirm $app 'Включить источники отчётов для общей базы?' $false
                Matrix-Head $window $cfg.head
                Matrix-Mark 'confirm-activation'
                Uia-Button $window 'Включить источники отчётов'
                Matrix-Confirm $app 'Включить источники отчётов для общей базы?' $true
                Matrix-Head $window ($cfg.head + 1)
                $proof.activationNotice = Uia-Text $window '^Источники отчётов включены\.'
                $notice = Uia-Text $window '^Проверенная резервная копия до включения источников: '
                $reportedPath = $notice -replace '^Проверенная резервная копия до включения источников:\s*', ''
                if ($reportedPath -match '^\\\\\?\\[A-Za-z]:\\') { $reportedPath = $reportedPath.Substring(4) }
                $backup = LocalPath $reportedPath
                $backupRoot = LocalPath (Join-Path $local 'local.analiz.rabot.tauri\shared-runtime\f32-activation-backups')
                Require (IsBelow $backup $backupRoot) 'Activation reserve escaped the expected private folder'
                $proof.backup = $backup; $proof.backupRoot = $backupRoot
            }
            { $_ -in @('InitialAB','AdvanceA') } {
                foreach ($book in $cfg.books) { Matrix-Import $app $window $book $cfg.bookDir }
            }
            'PruneA' {
                Matrix-Mark 'confirm-retention'
                Uia-Button $window 'Включить очистку снимков'
                Matrix-Confirm $app 'Включить автоочистку снимков в папке' $true
                $proof.cleanupNotice = Uia-Text $window 'Автоочистка включена'
                Matrix-Head $window $cfg.head
            }
            { $_ -in @('HoldB','ResumeB','ColdB') } {
                $proof.observedGeneration = $cfg.head
                Matrix-Mark 'saved-report-details'
                Matrix-Report $window
            }
        }
        Matrix-Mark 'client-close'
        Require ($app.CloseMainWindow() -and $app.WaitForExit(10000)) 'Stock app did not close gracefully'
        $proof.appClosed = $true
        $proof.status = 'OBSERVED'
    } catch {
        $proof.errorType = $_.Exception.GetType().Name
        $proof.errorLine = $_.InvocationInfo.ScriptLineNumber
        # Only own window / owned dialogs. No keystroke fallback or desktop-wide capture.
        try {
            if ($window) { $proof.visible = @(Uia-Names $window 120 | Select-Object -Unique -First 36) }
            if ($app -and !$app.HasExited) {
                $proof.dialogs = @(Owned-Dialogs $app | ForEach-Object {
                    [ordered]@{ title=$_.Current.Name; visible=@(Uia-Names $_ 60 | Select-Object -Unique -First 24) }
                })
            }
        } catch { $proof.witnessUnavailable = $true }
    } finally {
        if ($app -and !$app.HasExited) {
            try { $null = [F32Native]::StopIfOwned($app.Id, $cfg.sid) }
            catch { $proof.clientCleanupUnconfirmed = $true }
        }
        $proof | ConvertTo-Json -Depth 9 | Set-Content -LiteralPath $receipt -Encoding UTF8
    }
    if ($proof.status -ceq 'OBSERVED') { exit 0 }
    exit 42
}

function Invoke-MatrixController {
    $summary.matrix = [ordered]@{ status='BLOCKED'; checkpoint='prepare'; phases=@()
        personal='BLOCKED_PERSONAL_SWITCH_AND_ROLLBACK_NOT_AUTOMATED'
        releaseAcceptance='BLOCKED_FULL_STOCK_MATRIX_NOT_EXECUTED' }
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

        function Run-Observer([string]$Stage, [string[]]$Extra = @()) {
            $matrix.checkpoint = "observer-$Stage"
            $obsLog = Join-Path $ev "$Stage.log"
            & $python -B $adapter $Stage $root $runKey $a.exeHash @Extra 2> $obsLog
            if ($LASTEXITCODE -ne 0) {
                $matrix.observerError = @((Get-Content -LiteralPath $obsLog -Tail 4) | ForEach-Object { $_.ToString() })
                throw 'Snapshot observer rejected the evidence'
            }
            Get-Content -LiteralPath (Join-Path $ev "$Stage.json") -Raw -Encoding UTF8 | ConvertFrom-Json
        }
        function Workbook([string]$Name, [int]$Day, [string]$Source = '', [bool]$Warning = $false) {
            [ordered]@{ file="$Name.xlsx"; date=('2024-01-{0:00}' -f $Day); source=$Source; warning=$Warning }
        }
        function Run-Client($Client, $Verified, [string]$Phase, [long]$At, [object[]]$Books = @()) {
            $matrix.checkpoint = "ui-$Phase"
            $remaining = [Math]::Floor(840000 - $matrixBudget.Elapsed.TotalMilliseconds)
            Require ($remaining -gt 5000) 'Matrix time budget exhausted before the next UI phase'
            $waitMs = [int][Math]::Min(220000, $remaining)
            $config = Join-Path $inputDir "$($Client.sid)-$Phase.json"
            [ordered]@{ sid=$Client.sid; phase=$Phase; image=$Verified.image; installedHash=$Verified.exeHash
                documents=$Verified.knownFolders.documents; local=$Verified.knownFolders.localAppData
                shared=$shared; head=$At; bookDir=$bookDir; books=@($Books) } |
                    ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $config -Encoding UTF8
            $cmd = '"' + $powershell + '" -NoLogo -NoProfile -NonInteractive -STA -File "' +
                $worker + '" -Mode MatrixClient -ClientConfig "' + $config + '"'
            $started = [F32Native]::StartClient($Client.name, $Client.password, $powershell, $cmd, $inputDir)
            $result = Join-Path (Join-Path $root $Client.sid) "$Phase.json"
            $ended = $true
            try { $proc = Get-Process -Id $started -ErrorAction Stop }
            catch { $proc = $null }
            if ($proc) {
                try {
                    $ended = $proc.WaitForExit($waitMs)
                } finally { $proc.Dispose() }
            }
            $witness = if (Test-Path -LiteralPath $result -PathType Leaf) {
                try { Get-Content -LiteralPath (LocalPath $result) -Raw | ConvertFrom-Json }
                catch { [pscustomobject]@{ status='BLOCKED'; phase=$Phase; checkpoint='incomplete-evidence' } }
            } else { [pscustomobject]@{ status='BLOCKED'; phase=$Phase; checkpoint='no-worker-evidence' } }
            $matrix.phases += @($witness)
            Require ($ended -and $witness.status -ceq 'OBSERVED' -and $witness.phase -ceq $Phase -and
                $witness.sid -ceq $Client.sid -and $witness.exeHash -ceq $Verified.exeHash -and $witness.appClosed) 'A stock UI phase did not complete or close'
            $witness
        }

        $fixtures = Join-Path $inputDir 'observe_recovery.py'
        & $python -B $fixtures fixtures $bookDir 'СМУ16'
        Require ($LASTEXITCODE -eq 0 -and @(Get-ChildItem -LiteralPath $bookDir -File -Filter '*.xlsx').Count -eq 8) 'Fixture generation failed'
        $null = Run-Client $created[0] $a 'Seed' 0 @((Workbook 'legacy-Jan05' 5))
        $legacy = Run-Observer 'before-activation'
        $activation = Run-Client $created[0] $a 'Activate' $legacy.origin.head
        $after = Run-Observer 'activated' @('--backup', $activation.backup, '--backup-dir', $activation.backupRoot)
        $matrix.activation = [ordered]@{ oldHead=$legacy.origin.head; newHead=$after.origin.head; backup=$after.backup }
        $initial = @((Workbook 'A-Jan06' 6 'Источник А' $true), (Workbook 'B-Jan06' 6 'Источник Б' $true),
                     (Workbook 'B-Jan07' 7 'Источник Б' $true), (Workbook 'A-Jan08' 8 'Источник А'))
        $null = Run-Client $created[0] $a 'InitialAB' $after.origin.head $initial
        $baseline = Run-Observer 'b-offline'
        Require ($baseline.origin.head -eq $after.origin.head + 4) 'Expected one publication per initial daily part'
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
        foreach ($profile in @($a, $b)) {
            Assert-QuietCache (Join-Path $profile.knownFolders.localAppData 'local.analiz.rabot.tauri\shared-runtime')
        }
        $null = Run-Observer 'restore'
        $cold = Run-Client $created[1] $b 'ColdB' $pruned.origin.head
        Require $cold.cleanCheckout 'B cold checkout was not proven'
        $recovered = Run-Observer 'cold-resumed'
        $matrix.recovery = [ordered]@{ head=$recovered.origin.head; totals=$recovered.ab; warning=$recovered.warningB
            originalSnapshotHashes=$recovered.origin.generations; exactSyntheticUnc=$shared }
        $matrix.status = 'OBSERVED_SHARED_SUBSET'
        $matrix.checkpoint = 'shared-positive-finished'
    } catch {
        $matrix.failureType = $_.Exception.GetType().Name
        $matrix.failureLine = $_.InvocationInfo.ScriptLineNumber
    } finally {
        if (Test-Path Variable:priorTemp) { $env:TEMP = $priorTemp; $env:TMP = $priorTmp }
    }
}
