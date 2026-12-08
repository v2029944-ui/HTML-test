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
            if ($null -eq $_) { return $false }
            $current = $_.Current
            $controlType = $current.ControlType
            $null -ne $controlType -and $controlType.ProgrammaticName -eq "ControlType.$Role" -and $current.IsEnabled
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
        $scroll = $null
        if ($Item.TryGetCurrentPattern([Windows.Automation.ScrollItemPattern]::Pattern, [ref]$scroll)) { $scroll.ScrollIntoView() }
        else { $Item.SetFocus() }
        $null = Wait-Observed { !$Item.Current.IsOffscreen } 'control scrolled into the WebView2 viewport' 8
    }
    Require (!$Item.Current.IsOffscreen -and $Item.Current.IsEnabled) 'UIA control is not actionable'
    $action = $null
    if ($Item.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$action)) {
        $action.Invoke()
        return
    }
    if ($Item.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$action)) {
        $action.Toggle()
        return
    }
    if ($Item.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$action)) {
        $action.Expand()
        return
    }
    Require $false 'Control exposes no accessible activation pattern'
}
function Uia-Names($Root, [int]$Limit = 600, [switch]$IncludeOffscreen) {
    foreach ($item in $Root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)) {
        if ($Limit-- -le 0) { break }
        if (($IncludeOffscreen -or !$item.Current.IsOffscreen) -and $item.Current.Name) {
            ([string]$item.Current.Name -replace '[\x00-\x1f]+', ' ').Trim()
        }
    }
}
function Uia-Text($Root, [string]$Pattern, [int]$Seconds = 22, [switch]$IncludeOffscreen) {
    Wait-Observed {
        $seen = @(Uia-Names $Root -IncludeOffscreen:$IncludeOffscreen | Where-Object { $_ -match $Pattern })
        if ($seen.Count) { return $seen[0] }
    } $Pattern $Seconds
}
function Owned-Dialogs($App) {
    $App.Refresh()
    $hostHandle = $App.MainWindowHandle
    if ($hostHandle -eq [IntPtr]::Zero) { return }
    $owner = [F32Native]::GetAncestor($hostHandle, 3) # GA_ROOTOWNER
    $hostElement = [Windows.Automation.AutomationElement]::FromHandle($hostHandle)
    $process = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::ProcessIdProperty, $App.Id)
    $windowType = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Window)
    $seen = [Collections.Generic.HashSet[int]]::new()
    $top = [Windows.Automation.AutomationElement]::RootElement.FindAll([Windows.Automation.TreeScope]::Children, $process)
    $nested = $hostElement.FindAll([Windows.Automation.TreeScope]::Descendants, $windowType)
    foreach ($candidate in @($top) + @($nested)) {
        $current = $candidate.Current
        $handle = [IntPtr]$current.NativeWindowHandle
        if ($current.ProcessId -eq $App.Id -and !$current.IsOffscreen -and $handle -ne [IntPtr]::Zero -and
            $handle -ne $hostHandle -and $owner -ne [IntPtr]::Zero -and [F32Native]::GetAncestor($handle, 3) -eq $owner -and
            $seen.Add($current.NativeWindowHandle)) { $candidate }
    }
}
function Matrix-Confirm($App, [string]$Prompt, [bool]$Accept, [switch]$CaptureActivation) {
    $find = {
        $items = @(Owned-Dialogs $App | Where-Object {
            ($_.Current.Name + ' ' + ((Uia-Names $_ -IncludeOffscreen) -join ' ')).Contains($Prompt)
        })
        Require ($items.Count -le 1) 'Ambiguous owned confirmation'
        if ($items.Count -eq 1) { $items[0] }
    }
    $dialog = $null
    if ($CaptureActivation) {
        Uia-Button $window 'Включить источники отчётов'
        $wait = [Diagnostics.Stopwatch]::StartNew()
        while (!$dialog -and $wait.Elapsed.TotalSeconds -lt 7) {
            $dialog = & $find
            if (!$dialog) { Start-Sleep -Milliseconds 175 }
        }
        if (!$dialog) {
            Require (@(Owned-Dialogs $App).Count -eq 0) 'Unexpected dialog during activation'
            Matrix-Head $window $cfg.head
            $proof.activationRetry = $true
            Uia-Button $window 'Включить источники отчётов'
        }
    }
    if (!$dialog) { $dialog = Wait-Observed $find $Prompt }
    $want = if ($Accept) { '^(OK|ОК|Да|Yes)$' } else { '^(Cancel|Отмена|Нет|No)$' }
    $button = if ($Accept) { 'CommandButton_1' } else { 'CommandButton_2' }
    $buttons = @($dialog.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition) |
        Where-Object { $_.Current.ProcessId -eq $App.Id -and $_.Current.AutomationId -ceq $button -and
            $_.Current.Name -match $want -and $_.Current.IsEnabled })
    Require ($buttons.Count -eq 1) 'Native confirmation action is absent or ambiguous'
    if ($CaptureActivation) {
        $body = (Uia-Names $dialog -IncludeOffscreen) -join ' '
        $review = [regex]::Match($body, 'Поколение\s+([0-9]+),\s*ревизия SQLite\s+([0-9]+)\s+SHA-256:\s*([0-9a-f]{64})')
        Require $review.Success 'Shared activation dialog has no complete revision and digest'
        $details = [ordered]@{ generation = [long]$review.Groups[1].Value; revision = [long]$review.Groups[2].Value
            digest = $review.Groups[3].Value }
    }
    [F32Native]::AnswerTaskDialog([IntPtr]$dialog.Current.NativeWindowHandle, $App.MainWindowHandle, $App.Id, $Accept)
    if ($CaptureActivation) { $details }
}
function Matrix-Picker($App, [string]$Title, [string]$Path, [bool]$Folder) {
    $dialog = Wait-Observed {
        $items = @(Owned-Dialogs $App | Where-Object { $_.Current.Name -ceq $Title })
        Require ($items.Count -le 1) 'Ambiguous native picker'
        if ($items.Count -eq 1) { $items[0] }
    } $Title
    # The shell lists the files in UIA but omits the native filename edit control.
    [F32Native]::ChooseNativeFile([IntPtr]$dialog.Current.NativeWindowHandle, $App.MainWindowHandle,
        $App.Id, $Title, $Path, $Folder)
}
function Matrix-Choice($Root, [string]$Name, [string]$Option) {
    $selectors = @{'Период отчёта'='importType'; 'Источник отчёта'='f32ImportSource'}
    $label = '^' + [regex]::Escape($Name) + '(?=$|\s|:)'
    $combo = Wait-Observed {
        $all = @($Root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition))
        $candidates = @($all | Where-Object {
            $current = $_.Current
            $current.IsEnabled -and $current.ControlType.ProgrammaticName -in @('ControlType.ComboBox','ControlType.Button','ControlType.List','ControlType.Custom') -and
                ($current.Name -match $label -or $current.AutomationId -ceq $selectors[$Name] -or
                ($current.LabeledBy -and $current.LabeledBy.Current.Name -ceq $Name))
        })
        Require ($candidates.Count -le 1) "Ambiguous form selector: $Name"
        if ($candidates.Count -eq 1) { return $candidates[0] }
        $byOptions = @($all | Where-Object {
            $_.Current.IsEnabled -and $_.Current.ControlType.ProgrammaticName -in @('ControlType.ComboBox','ControlType.List') -and
                @(Uia-Elements $_ $Option).Count -eq 1
        })
        Require ($byOptions.Count -le 1) "Ambiguous form selector option: $Option"
        if ($byOptions.Count -eq 1) { return $byOptions[0] }
        $proof.choiceControls = @($all | Where-Object {
            $_.Current.Name -match $label -or $_.Current.ControlType.ProgrammaticName -eq 'ControlType.ComboBox'
        } | Select-Object -First 16 | ForEach-Object {
            [ordered]@{ name=$_.Current.Name; role=$_.Current.ControlType.ProgrammaticName; id=$_.Current.AutomationId
                enabled=$_.Current.IsEnabled; visible=!$_.Current.IsOffscreen }
        })
    } "enabled form selector $Name"
    if ($combo.Current.IsOffscreen) {
        $scroll = $null
        if ($combo.TryGetCurrentPattern([Windows.Automation.ScrollItemPattern]::Pattern, [ref]$scroll)) { $scroll.ScrollIntoView() }
        else { $combo.SetFocus() }
    }
    $expand = $null
    if ($combo.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$expand)) { $expand.Expand() }
    else { Uia-Invoke $combo }
    $item = Wait-Observed {
        $items = @(Uia-Elements $combo $Option | Where-Object { $_.Current.IsEnabled })
        if (!$items.Count) {
            $items = @(Uia-Elements $Root $Option | Where-Object {
                $_.Current.IsEnabled -and !$_.Current.IsOffscreen -and
                    $_.Current.ControlType.ProgrammaticName -in @('ControlType.ListItem','ControlType.MenuItem')
            })
        }
        Require ($items.Count -le 1) 'Ambiguous choice item'
        if ($items.Count -eq 1) { $items[0] }
    } "$Name / $Option"
    $selection = Uia-Pattern $item ([Windows.Automation.SelectionItemPattern]::Pattern) 'Cannot select an exact choice'
    $selection.Select()
    if ($expand -and $expand.Current.ExpandCollapseState -eq [Windows.Automation.ExpandCollapseState]::Expanded) { $expand.Collapse() }
    $null = Wait-Observed {
        $pattern = $null
        if ($combo.TryGetCurrentPattern([Windows.Automation.SelectionPattern]::Pattern, [ref]$pattern) -and
            @($pattern.Current.GetSelection() | Where-Object { $_.Current.Name -ceq $Option }).Count -eq 1) { return $true }
        $pattern = $null
        if ($combo.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref]$pattern) -and
            $pattern.Current.Value -ceq $Option) { return $true }
        if ($Name -ceq 'Период отчёта' -and $Option -ceq 'День' -and
            @(Uia-Names $Root | Where-Object { $_ -match '^Дата первого дня · ' }).Count -gt 0) { return $true }
        foreach ($fresh in @(Uia-Elements $combo $Option)) {
            $pattern = $null
            if ($fresh.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern) -and
                $pattern.Current.IsSelected) { return $true }
        }
    } "selected option $Name / $Option" 12
}
function Matrix-Date($Root, [string]$Date) {
    $culture = [Globalization.CultureInfo]::GetCultureInfo('ru-RU')
    $target = [DateTime]::ParseExact($Date, 'yyyy-MM-dd', [Globalization.CultureInfo]::InvariantCulture)
    $buttons = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Button)
    $trigger = Wait-Observed {
        $fields = @($Root.FindAll([Windows.Automation.TreeScope]::Descendants, $buttons) | Where-Object {
            $_.Current.IsEnabled -and $_.Current.Name -match '^Дата первого дня · (Выбрать дату|[0-9]{2}\.[0-9]{2}\.[0-9]{4})$'
        })
        Require ($fields.Count -le 1) 'Ambiguous first-day calendar'
        if ($fields.Count -eq 1) { $fields[0] }
    } 'stock first-day calendar'
    Uia-Invoke $trigger
    $monthHeading = Uia-Text $Root '^[А-ЯЁ][а-яё]+ [0-9]{4}$'
    Uia-Button $Root $monthHeading
    Uia-Button $Root ($monthHeading.Substring($monthHeading.Length - 4))
    $block = Uia-Text $Root '^[0-9]{4} – [0-9]{4}$'
    $first = [int]$block.Substring(0, 4)
    $last = [int]$block.Substring($block.Length - 4)
    $step = if ($target.Year -lt $first) { -12 } else { 12 }
    $button = if ($step -lt 0) { 'Назад по календарю' } else { 'Вперёд по календарю' }
    for ($i=0; ($target.Year -lt $first -or $target.Year -gt $last) -and $i -lt 30; $i++) {
        Uia-Button $Root $button
        $first += $step
        $last += $step
        $null = Uia-Text $Root ('^{0:D4} – {1:D4}$' -f $first, $last)
    }
    Require ($target.Year -ge $first -and $target.Year -le $last) 'Calendar did not reach the synthetic report year'
    Uia-Button $Root ([string]$target.Year)
    Uia-Button $Root ($culture.TextInfo.ToTitleCase($target.ToString('MMMM', $culture)))
    $dayLabel = '{0} {1} {2} г.' -f $target.Day, $culture.DateTimeFormat.MonthGenitiveNames[$target.Month - 1], $target.Year
    $day = Wait-Observed {
        $matching = @($Root.FindAll([Windows.Automation.TreeScope]::Descendants, $buttons) | Where-Object {
            $_.Current.IsEnabled -and !$_.Current.IsOffscreen -and ($_.Current.Name -replace '\s+', ' ') -ceq $dayLabel
        })
        Require ($matching.Count -le 1) 'Ambiguous calendar day'
        if ($matching.Count -eq 1) { $matching[0] }
    } $dayLabel
    Uia-Invoke $day
    Uia-Button $Root 'Подтвердить'
    $null = Uia-Named $Root ('Дата первого дня · ' + $target.ToString('dd.MM.yyyy')) 'Button'
}
function Matrix-Mark([string]$Checkpoint) {
    $proof.checkpoint = $Checkpoint
    $proof.observedAt = [DateTime]::UtcNow.ToString('o')
    $proof | ConvertTo-Json -Depth 9 | Set-Content -LiteralPath $receipt -Encoding UTF8
}
function Matrix-DatabasePage($Window) {
    $shortcut = @(Uia-Names $Window | Where-Object { $_ -match '^(Локальная|Общая) база SQLite\..+ · Открыть базы данных$' } | Select-Object -Unique)
    Require ($shortcut.Count -le 1) 'Ambiguous database shortcut'
    if ($shortcut.Count -eq 1) { Uia-Button $Window $shortcut[0]; return }
    Uia-Button $Window 'Импорт Excel'
    Uia-Button $Window 'Базы данных'
}
function Matrix-Head($Window, [long]$Generation) {
    Uia-Text $Window "Общая база подключена\s*·\s*версия $Generation(?![0-9])" | Out-Null
}
function Matrix-Connect($App, $Window, [string]$SharePath, [long]$Generation, [switch]$ExpectRefusal) {
    Matrix-DatabasePage $Window
    Uia-Button $Window 'Подключить общую папку'
    Matrix-Picker $App 'Общая папка команды' $SharePath $true
    if ($ExpectRefusal) {
        $proof.refusal = Uia-Text $Window 'Не удалось подтвердить контрольную запись общей F-32\.' -IncludeOffscreen
        $null = Uia-Text $Window '^Локальная база SQLite\.'
        $null = Uia-Named $Window 'Подключить общую папку' 'Button'
    } else { Matrix-Head $Window $Generation }
}
function Matrix-Import($App, $Window, $Book, [string]$Books, [bool]$Personal = $false) {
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
            $buttons = [Windows.Automation.PropertyCondition]::new(
                [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Button)
            $items = @($Window.FindAll([Windows.Automation.TreeScope]::Descendants, $buttons) | Where-Object {
                $_.Current.IsEnabled -and $_.Current.Name -match '^Файл \.xlsx(?:: .+)?$'
            })
            Require ($items.Count -le 1) 'Ambiguous Excel chooser'
            if ($items.Count -eq 1) { $items[0] }
        } 'stock Excel file input'
        Uia-Invoke $file
    }
    Matrix-Picker $App 'Выберите XLSX для нативного импорта' $bookPath $false
    $null = Uia-Text $Window ([regex]::Escape($Book.file))
    Uia-Button $Window 'Названия повторяются для каждого периода'
    Matrix-Choice $Window 'Период отчёта' 'День'
    Matrix-Date $Window $Book.date
    if ($Book.source) { Matrix-Choice $Window 'Источник отчёта' $Book.source }
    Uia-Button $Window 'Проверить Excel'
    $null = Uia-Text $Window 'Проверка завершена|Excel проверен' 45
    Matrix-Mark ('preview-' + $Book.file)
    $caption = if ($Book.source) { 'Вклад по дням' } else { 'Найденные периоды — ограниченная выборка' }
    $previewTable = Wait-Observed {
        $tables = @($Window.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition) |
            Where-Object { $_.Current.ControlType.ProgrammaticName -in @('ControlType.Table','ControlType.DataGrid') -and
                ($_.Current.Name -ceq $caption -or @(Uia-Elements $_ $caption).Count -gt 0) })
        $matching = @($tables | Where-Object { @(Uia-Elements $_ $Book.date).Count -gt 0 })
        Require ($matching.Count -le 1) 'Ambiguous preview tables'
        if ($matching.Count -eq 1) { $matching[0] }
    } ('preview row for ' + $Book.date)
    if ($Book.source) {
        $null = Uia-Text $Window ("^Источник:\s*" + [regex]::Escape($Book.source) + '$') -IncludeOffscreen
        if ($Book.warning) { $null = Uia-Text $Window 'Есть замечания к качеству Excel' -IncludeOffscreen }
        if ($null -ne $Book.combined) {
            $amount = [regex]::Escape([string]$Book.combined)
            $previewAmount = Uia-Text $previewTable ("^(?:$amount|— \(известная сумма: $amount, данные неполные\))$") -IncludeOffscreen
            $proof.previews += @([ordered]@{ date=$Book.date; source=$Book.source; amount=$previewAmount })
        }
    }
    Matrix-Mark ('confirm-' + $Book.file)
    Uia-Button $Window 'Перейти к сохранению'
    if ($Book.replace) {
        $checkbox = Uia-Named $Window 'Заменить прежний вклад выбранного источника' 'CheckBox'
        $toggle = Uia-Pattern $checkbox ([Windows.Automation.TogglePattern]::Pattern) 'Missing source replacement confirmation'
        if ($toggle.Current.ToggleState -ne [Windows.Automation.ToggleState]::On) { $toggle.Toggle() }
        $null = Wait-Observed { $toggle.Current.ToggleState -eq [Windows.Automation.ToggleState]::On } 'enabled replacement confirmation' 8
    }
    $save = if ($Personal) { 'Сохранить в личную базу' } else { 'Сохранить в общую базу' }
    Uia-Button $Window $save
    Matrix-Confirm $App 'Повторно проверить Excel и атомарно сохранить' $true
    $pattern = if ($Book.source) { 'Источник «' + [regex]::Escape($Book.source) + '»\. Изменено дней:\s*' + $Book.changed + '\.' }
        else { 'Сохранено отчётов:\s*1' }
    $proof.imports += @(Uia-Text $Window $pattern 65)
    Matrix-Mark ("saved-" + $Book.file)
}
function Matrix-Report($Window, [switch]$Personal) {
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
                # The mixed report's full amount is unknown; the source breakdown exposes its known amounts.
                if ($buttons.Count -eq 1 -and @((Uia-Names $parent 60 -IncludeOffscreen) | Where-Object { $_ -ceq '—' }).Count) {
                    return $buttons[0]
                }
                $parent = $walker.GetParent($parent)
            }
        }
    } '6 января 2024 / неполная сумма / Открыть'
    Uia-Invoke $open
    if ($Personal) {
        # Personal details display the work rows; the SQLite observer matches those rows to A and B.
        $proof.reportWitness = @(
            Uia-Text $Window '^Работы выбранного отчёта$' -IncludeOffscreen
            Uia-Text $Window '^130[,.]00$' -IncludeOffscreen
            Uia-Text $Window '^60[,.]00$' -IncludeOffscreen
            Uia-Text $Window '^Сумма отсутствует$' -IncludeOffscreen
            Uia-Text $Window '^Количество отсутствует$' -IncludeOffscreen
        )
        return
    }
    $heading = Uia-Text $Window '^Источники отчёта$' -IncludeOffscreen
    $listItems = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::ListItem)
    $proof.reportWitness = @($heading)
    foreach ($source in @(@{ name='Источник А'; amount=130 }, @{ name='Источник Б'; amount=60 })) {
        $pattern = [regex]::Escape($source.name) + '.{0,80}сумма:\s*' + $source.amount + '[,.]00'
        $proof.reportWitness += Wait-Observed {
            $matching = @(foreach ($item in $Window.FindAll([Windows.Automation.TreeScope]::Descendants, $listItems)) {
                $text = ($item.Current.Name + ' ' + ((Uia-Names $item 24 -IncludeOffscreen) -join ' ')).Trim()
                if ($text -match $pattern) { $text }
            })
            Require ($matching.Count -le 1) 'Ambiguous source report breakdown'
            if ($matching.Count -eq 1) { $matching[0] }
        } "report source $($source.name) with known sum $($source.amount)"
    }
    $proof.reportWitness += Uia-Text $Window '^Количество отсутствует$' -IncludeOffscreen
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
        $cfg.phase -cmatch '^(Seed|Activate|InitialAB|HoldB|AdvanceA|PruneA|ResumeB|ColdB|MissingControlB|AfterControlB|WrongUncB|WriteRecoveredA|ReturnLegacy|PersonalSeed|PersonalActivate|PersonalAB|PersonalRestore|PersonalVerify)$' -and
        (Split-Path $cfgPath -Leaf) -ceq "$($cfg.sid)-$($cfg.phase).json") 'Unexpected matrix worker identity'
    $root = Split-Path (Split-Path $cfgPath -Parent) -Parent
    Require ((Split-Path $root -Leaf) -match '^f32-preflight-[0-9a-f]{32}$' -and
        (Split-Path $root -Parent) -ieq $env:ProgramData -and
        $cfg.shared -match '^\\\\localhost\\f32-[0-9a-f]{32}\$\\f32-[0-9a-f]{32}\\active$') 'Unexpected synthetic matrix location'
    $receipt = Join-Path (Join-Path $root $cfg.sid) "$($cfg.phase).json"
    Require (!(Test-Path -LiteralPath $receipt)) 'This matrix receipt already exists'
    $proof = [ordered]@{ status = 'BLOCKED'; phase = $cfg.phase; sid = $cfg.sid; previews = @(); imports = @(); appClosed = $false }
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
        $local = LocalPath $env:LOCALAPPDATA
        $docs = LocalPath $cfg.documents
        $exe = LocalPath $cfg.image
        Require ($local -ieq $cfg.local -and $docs -ieq $cfg.documents -and
            (IsBelow $exe $local) -and (Hash $exe) -ceq $cfg.installedHash) 'Pinned installation or profile changed'
        if ($cfg.phase -in @('ColdB','MissingControlB','AfterControlB','WrongUncB')) {
            Matrix-Mark 'isolate-B-checkout-before-launch'
            # Only this disposable user's exact cache root, never Documents or its SQLite.
            $parent = LocalPath (Join-Path $local 'local.analiz.rabot.tauri')
            Require (IsBelow $parent $local) 'B cache escaped the profile'
            $path = LocalPath (Join-Path $parent 'shared-runtime')
            $park = Join-Path $parent ('shared-runtime-pre-' + $cfg.phase)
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
        if ($cfg.phase -clike 'Personal*') {
            Matrix-DatabasePage $window
        } elseif ($cfg.phase -in @('Seed','HoldB','ColdB','AfterControlB')) {
            Matrix-Connect $app $window $cfg.shared $cfg.head
        } elseif ($cfg.phase -in @('MissingControlB','WrongUncB')) {
            $source = if ($cfg.phase -ceq 'WrongUncB') { (Split-Path -Parent $cfg.shared) + '\wrong-unc' } else { $cfg.shared }
            Matrix-Connect $app $window $source $cfg.head -ExpectRefusal
        } else {
            Matrix-DatabasePage $window
            Matrix-Head $window $cfg.head
        }

        switch ($cfg.phase) {
            'PersonalSeed' {
                $null = Uia-Named $window 'Проверить копию и перейти на v6…' 'Button'
                Matrix-Import $app $window $cfg.books[0] $cfg.bookDir $true
            }
            'PersonalActivate' {
                $go = 'Проверить копию и перейти на v6…'
                Uia-Button $window $go
                Matrix-Confirm $app 'Включить A/B при следующем запуске?' $false
                $null = Uia-Text $window 'Переключение не подтверждено. Личная база сохранена.'
                Uia-Button $window $go
                Matrix-Confirm $app 'Включить A/B при следующем запуске?' $true
                $proof.personalNotice = Uia-Text $window 'Личная база v6 будет открыта после перезапуска. Проверенные копии сохранены.'
            }
            'PersonalAB' {
                $null = Uia-Named $window 'Проверить копию и вернуться к v4…' 'Button'
                foreach ($book in $cfg.books) { Matrix-Import $app $window $book $cfg.bookDir $true }
                Matrix-Report $window -Personal
            }
            'PersonalRestore' {
                Uia-Button $window 'Проверить копию и вернуться к v4…'
                Matrix-Confirm $app 'Вернуться к v4 при следующем запуске?' $true
                $proof.personalNotice = Uia-Text $window 'Личная база v4 будет открыта после перезапуска. Проверенные копии сохранены.'
            }
            'PersonalVerify' {
                $proof.personalNotice = (Uia-Named $window 'Проверить копию и перейти на v6…' 'Button').Current.Name
            }
            'Seed' { Matrix-Import $app $window $cfg.books[0] $cfg.bookDir }
            'Activate' {
                Matrix-Mark 'cancel-activation'
                $cancelled = Matrix-Confirm $app 'Включить источники отчётов для общей базы?' $false -CaptureActivation
                Matrix-Head $window $cfg.head
                Matrix-Mark 'confirm-activation'
                $reviewed = Matrix-Confirm $app 'Включить источники отчётов для общей базы?' $true -CaptureActivation
                Require ($reviewed.generation -eq $cfg.head -and $reviewed.generation -eq $cancelled.generation -and
                    $reviewed.revision -eq $cancelled.revision -and $reviewed.digest -ceq $cancelled.digest) 'Cancellation changed the reviewed share'
                $proof.reviewed = $reviewed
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
            { $_ -in @('InitialAB','AdvanceA','WriteRecoveredA') } {
                foreach ($book in $cfg.books) { Matrix-Import $app $window $book $cfg.bookDir }
            }
            'PruneA' {
                Matrix-Mark 'confirm-retention'
                Uia-Button $window 'Включить очистку снимков'
                Matrix-Confirm $app 'Включить автоочистку снимков в папке' $true
                $proof.cleanupNotice = Uia-Text $window 'Автоочистка включена'
                Matrix-Head $window $cfg.head
            }
            { $_ -in @('HoldB','ResumeB','ColdB','AfterControlB') } {
                $proof.observedGeneration = $cfg.head
                Matrix-Mark 'saved-report-details'
                Matrix-Report $window
            }
            'ReturnLegacy' {
                Matrix-Mark 'return-shared-v4'
                $backup = LocalPath $cfg.activationBackup
                $reserve = LocalPath (Join-Path $local 'local.analiz.rabot.tauri\shared-runtime\f32-activation-backups')
                Require (IsBelow $backup $reserve) 'Return source is outside the verified v4 reserve folder'
                $destination = (Split-Path -Parent $cfg.shared) + '\returned-v4'
                $archivePath = Join-Path $local 'local.analiz.rabot.tauri\shared-runtime\f32-shared-returns'
                Require (!(Test-Path -LiteralPath $archivePath)) 'Private return evidence already exists'
                Uia-Button $window 'Восстановить v4 в новой общей папке…'
                Matrix-Picker $app 'Выбрать проверенный резерв v4 до включения A/B' $backup $false
                Matrix-Picker $app 'Выбрать отдельную пустую общую папку для v4' $destination $true
                Matrix-Confirm $app 'Восстановить v4 в отдельной общей папке?' $true
                Matrix-Mark 'return-shared-v4-evidence'
                $proof.returnMessages = @()
                $proof.v6Archive = Wait-Observed {
                    $messages = @(Uia-Names $window -IncludeOffscreen | Where-Object {
                        $_ -match '^(База v4 проверена|Не удалось|Ошибка|Проверенный резерв v4 изменился|Общая база изменилась|Папка возврата уже обновилась|Выберите новую пустую общую папку|Путь подтверждённой папки или резерва изменился|Исходн.+ F-32|Access is denied|database)|\(os error \d+\)$'
                    })
                    $proof.returnMessages = @($proof.returnMessages + $messages | Select-Object -Unique -First 10)
                    if (!(Test-Path -LiteralPath $archivePath -PathType Container)) { return }
                    $archiveRoot = LocalPath $archivePath
                    $archives = @(Get-ChildItem -LiteralPath $archiveRoot -Directory | Where-Object Name -Match '^[0-9a-f]{64}$' | ForEach-Object {
                        $candidate = Join-Path $_.FullName 'prepared\latest-v6.sqlite3'
                        if (Test-Path -LiteralPath $candidate -PathType Leaf) { LocalPath $candidate }
                    })
                    Require ($archives.Count -le 1) 'Ambiguous private v6 return reserve'
                    if ($archives.Count -eq 1 -and
                        (Test-Path -LiteralPath ($destination + '\analiz-generation-00000000000000000001.snapshot') -PathType Leaf)) {
                        Require (IsBelow $archives[0] $archiveRoot) 'Returned v6 reserve is outside the private return folder'
                        $archives[0]
                    }
                } 'published v4 and its paired private v6 archive' 55
                Matrix-Head $window $cfg.head
            }
        }
        Matrix-Mark 'client-close'
        Require ($app.CloseMainWindow() -and $app.WaitForExit(10000)) 'Stock app did not close gracefully'
        $proof.appClosed = $true
        $proof.status = 'OBSERVED'
    } catch {
        $proof.errorType = $_.Exception.GetType().Name
        $proof.errorLine = $_.InvocationInfo.ScriptLineNumber
        $requirement = [string]$_.Exception.Data['F32Requirement']
        $native = $_.Exception.InnerException
        if ($native -is [ComponentModel.Win32Exception]) {
            $proof.nativeError = $native.NativeErrorCode
            $proof.nativeApi = [string]$native.Data['F32Api']
        }
        if (!$requirement -and $native) { $requirement = [string]$native.Data['F32Requirement'] }
        if ($native -and $native.Data['F32PickerControls']) { $proof.pickerFields = [string]$native.Data['F32PickerControls'] }
        if ($requirement -and $requirement.Length -le 160 -and $requirement -notmatch '[\\\r\n]') { $proof.requirement = $requirement }
        $proof.stack = @([regex]::Matches([string]$_.ScriptStackTrace, '(?m)^at ([a-z0-9<>-]+), .*?(stock-[a-z-]+\.ps1): line ([0-9]+)\r?$', 'IgnoreCase') |
            ForEach-Object { $_.Groups[1].Value + ' ' + $_.Groups[2].Value + ':' + $_.Groups[3].Value })
        # Only the verified application window and its owned dialogs are inspected.
        try {
            if ($window) { $proof.visible = @(Uia-Names $window 300 | Select-Object -Unique -First 65) }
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
