"""Check actual WebView2 print-button previews on a private four-day SQLite fixture."""
import csv
import io
import json
from datetime import date
from math import isclose
from pathlib import Path

from playwright.sync_api import expect

from reference_print_probe import probe_reference_print
from shared_period_controls import common_period


def period_print_workbooks(organizations):
    first, second, third, fourth = organizations
    for day, a_amount, b_amount in [(1, 20000, 15000), (2, 20000, 0), (3, 20000, None), (4, 24000, 0)]:
        rows = [['Работа', 'Количество', 'Сумма'],
                [first, 14, a_amount], ['A', 10, a_amount], ['A', 4, None]]
        if b_amount is not None:
            rows.extend([[second, 5, b_amount], ['B', 5, b_amount]])
        c_third = 400 * (day + 1)
        c_fourth = 400 * (day + 4)
        rows.extend([[third, 2, c_third], ['Контрольная работа', 2, c_third],
                     [fourth, 4, c_fourth], ['Контрольная работа', 4, c_fourth]])
        yield f'2024-01-0{day}', rows


def _csv_rows(button):
    # Read the actual exported Blob and cancel its exact link before download.
    # This observer is scoped to the CSV click and removed before opening print.
    source = button.evaluate("""async button => {
      const create = URL.createObjectURL;
      let blob, url, downloads=0;
      function intercept(event) {
        const node=event.target;
        if (node instanceof HTMLAnchorElement && node.download && node.href===url) {
          event.preventDefault(); downloads++;
        }
      }
      URL.createObjectURL = function(value) {
        const result=create.call(URL,value);
        if(value.type==='text/csv;charset=utf-8'){blob=value;url=result;}
        return result;
      };
      document.addEventListener('click',intercept,true);
      try {
        button.click();
        if(!blob || downloads!==1) throw Error('Expected exactly one intercepted CSV download');
        return await blob.text();
      } finally {
        document.removeEventListener('click',intercept,true);
        URL.createObjectURL=create;
      }
    }""")
    return list(csv.reader(io.StringIO(source.lstrip('\ufeff')), delimiter=';'))


def _number(value):
    if value in ('', '—'):
        return None
    return float(''.join(value.split()).replace('−', '-').replace(',', '.').removesuffix('%'))


def _verify_csv(visible, exported, *, points):
    header, *rows = visible
    start = exported.index(header) + 1
    csv_rows = exported[start:start + len(rows)]
    assert len(csv_rows) == len(rows), csv_rows
    numeric = (4, 5, 9, 10) if points else (1, 3, 5, 6)
    dates = (2, 3, 7, 8) if points else ()
    for on_screen, raw in zip(rows, csv_rows, strict=True):
        assert len(on_screen) == len(raw) == len(header), (on_screen, raw)
        for index, (cell, exported_cell) in enumerate(zip(on_screen, raw, strict=True)):
            if index in numeric:
                rendered, expected = _number(cell), _number(exported_cell)
                assert (rendered is expected if expected is None else
                        rendered is not None and isclose(rendered, expected, abs_tol=0.0051)), (cell, exported_cell)
            elif index in dates and exported_cell:
                assert cell == date.fromisoformat(exported_cell).strftime('%d.%m.%Y'), (cell, exported_cell)
            else:
                assert cell == exported_cell, (cell, exported_cell)


def _check_button(page, host, table, output, pid, *, points):
    button_name, title, kind = (('Печать страницы', 'Точки динамики периодов', 'points') if points else
                                ('Печать итогов', 'Итоги двух интервалов', 'totals'))
    trigger = host.get_by_role('button', name=button_name, exact=True)
    expect(trigger).to_be_visible()
    expect(trigger).to_be_enabled()
    rows = table.evaluate("""table => Array.from(table.rows, row =>
        Array.from(row.cells, cell => cell.textContent.trim()))""")
    exported = _csv_rows(host.get_by_role('button', name='Скачать таблицу CSV: Динамика периодов'))
    _verify_csv(rows, exported, points=points)
    trigger.evaluate("""button => {
        window.periodPrintEvidence = {activations:[], contents:[]};
        const capture=window.periodPrintEvidence;
        button.addEventListener('click',event=>capture.activations.push({
            label:button.textContent.trim(),trusted:event.isTrusted
        }),{capture:true,once:true});
        addEventListener('beforeprint',function inspect() {
            const report=document.getElementById('printReport'),table=report.querySelector('table');
            capture.contents.push({
                title:report.querySelector('h1')?.textContent,
                caption:report.querySelector('p')?.textContent,
                classes:table?.className,
                rows:table?Array.from(table.rows,row=>Array.from(row.cells,cell=>cell.textContent.trim())):[]
            });
        },{once:true});
    }""")
    prefix = 'reference-print-period-' + kind
    probe = probe_reference_print(page, output, pid, trigger=trigger, artifact_prefix=prefix)
    assert probe['status'] == 'observed-button-cancel' and probe['cancel_observed'], probe['status']
    captured = page.evaluate('window.periodPrintEvidence')
    (output / f'{prefix}-content.json').write_text(json.dumps(
        {'button': button_name, 'visible': rows, 'csv': exported, 'beforeprint': captured,
         'preview': probe['status']}, ensure_ascii=False, indent=2), encoding='utf-8')
    assert captured['activations'] == [{'label': button_name, 'trusted': True}], captured
    assert len(captured['contents']) == 1, captured
    printed = captured['contents'][0]
    assert printed['title'] == title, printed
    assert set(printed['classes'].split()) == {'period-dynamics-print', 'period-dynamics-print-' + kind}, printed
    assert all(day in printed['caption'] for day in ('01.01.2024', '02.01.2024', '03.01.2024', '04.01.2024')), printed
    assert printed['rows'] == rows, printed
    expect(trigger).to_be_visible()
    return rows[1:]


def check_period_comparison_print(page, temporary, output, pid, api, make_workbook, navigate):
    assert Path(api(page, 'info')['dataFile']).resolve() == (temporary / 'reports.sqlite3').resolve()
    initial = api(page, 'nativeSettingsBootstrap')
    assert initial['reports'] == initial['groups'] == 0, initial
    organizations = initial['org_names']
    assert len(organizations) == 4, organizations
    for stamp, rows in period_print_workbooks(organizations):
        source = temporary / f'period-print-{stamp}.xlsx'
        source.write_bytes(make_workbook(rows))
        options = {'sheet': 'xl/worksheets/sheet1.xml', 'kind': 'day', 'start': stamp,
                   'organizations': organizations}
        preview = api(page, 'nativeLegacyImportPreview', str(source), options)
        assert preview['reportCount'] == 1 and preview['conflicts']['new_reports'] == 1, preview
        saved = api(page, 'nativeLegacyImportApply', str(source), options, preview['reviewToken'],
                    {'replaceExact': False, 'acceptCrossType': False, 'acceptQuality': True})
        assert saved['reports'] == 1, saved

    before_group = api(page, 'nativeSettingsBootstrap')
    api(page, 'unifiedGroupSave', before_group['revision'], None, 'period-print-group', 'G', ['A', 'B'])
    snapshot = page.evaluate('window.unifiedUI.refresh()')
    assert snapshot['reports'] == 4 and snapshot['groups'] == 1, snapshot
    choices = api(page, 'unifiedNameOptions', snapshot['revision'], '', None, 50)['rows']
    selection = [entry for entry in choices if (entry['name'], entry['kind']) in
                 [('G', 'group'), ('Контрольная работа', 'work')]]
    assert len(selection) == 2, choices
    await_scope = """async ({organizations,selection}) => {
      await referenceFilters.setOrganizations(organizations);
      await referenceFilters.setWorks(false,new Map(selection.map(entry=>[entry.key,entry])));
    }"""
    page.evaluate(await_scope, {'organizations': organizations, 'selection': selection})
    common_period(page, 'День', '2024-01-03', '2024-01-04', base='2024-01-01')
    navigate(page, 'comparison')
    comparison = page.locator('#comparison')
    comparison.get_by_role('button', name='Динамика периодов', exact=True).click()
    comparison.get_by_role('group', name='Показатель динамики').get_by_role(
        'button', name='Сумма / количество', exact=True).click()
    dynamics = comparison.locator('.period-dynamics')
    totals_table = dynamics.locator('.period-dynamics-totals table')
    group = totals_table.get_by_role('row').filter(has_text='G (группа)')
    expect(group.get_by_role('cell').nth(1)).to_have_text('1\u00a0833,33', timeout=90_000)
    expect(group.get_by_role('cell').nth(3)).to_have_text('1\u00a0760,00')
    expect(group.get_by_role('cell').nth(5)).to_have_text('—')
    _check_button(page, dynamics, totals_table, output, pid, points=False)

    comparison.get_by_role('group', name='Линии', exact=True).get_by_role(
        'button', name='Подразделения', exact=True).click()
    comparison.get_by_label('Состав показателя').select_option('selected')
    dynamics.get_by_role('button', name='Таблица точек', exact=True).click()
    points_table = dynamics.get_by_role('table').filter(
        has=page.get_by_role('columnheader', name='Значение базы', exact=True))
    second = organizations[1]
    missing = points_table.get_by_role('row').filter(has=page.get_by_role(
        'cell', name=second, exact=True)).filter(has_text='День 1')
    expect(missing).to_contain_text('Нет отчёта', timeout=90_000)
    points = _check_button(page, dynamics, points_table, output, pid, points=True)
    missing, zero = [row for row in points if row[1] == second]
    assert missing[0] == 'День 1' and missing[10] == '—' and 'Нет отчёта' in missing[11], missing
    assert zero[0] == 'День 2' and _number(zero[5]) == _number(zero[10]) == 0, zero
    final = api(page, 'nativeSettingsBootstrap')
    assert final['revision'] == snapshot['revision'] and final['reports'] == 4, final
