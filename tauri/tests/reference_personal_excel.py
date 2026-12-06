"""Manual native Excel on the existing disposable personal-v6 WebView2 fixture."""
from contextlib import closing
import json
import sqlite3
from xml.sax.saxutils import escape
from zipfile import ZipFile

from playwright.sync_api import expect


DAY = '2024-01-06'
PROMPT = 'Применить проверенный Excel в диагностической личной v6?'


def workbook(path, rows):
    cells = ['<worksheet><sheetData>']
    for line, row in enumerate([('Работа', 'Количество', 'Сумма'), *rows], 1):
        cells.append(f'<row r="{line}">')
        for column, value in zip('ABC', row):
            if value:
                cells.append(f'<c r="{column}{line}" t="inlineStr"><is><t>{escape(value)}</t></is></c>')
        cells.append('</row>')
    cells.append('</sheetData></worksheet>')
    with ZipFile(path, 'w') as package:
        package.writestr('xl/worksheets/sheet1.xml', ''.join(cells))
        package.writestr('xl/workbook.xml', '<workbook xmlns:r="r"><sheets><sheet name="Отчёт" r:id="r1"/></sheets></workbook>')
        package.writestr('xl/_rels/workbook.xml.rels', '<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>')


def saved_parts(database, source_a, source_b):
    with closing(sqlite3.connect(database.as_uri() + '?mode=ro', uri=True)) as db:
        count, amount = db.execute('SELECT sum(count),sum(amount) FROM daily_report_part_rows WHERE day=?', (DAY,)).fetchone()
        a_amount = db.execute('SELECT sum(amount) FROM daily_report_part_rows WHERE day=? AND source_id=?',
                              (DAY, source_a)).fetchone()[0]
        b_row = db.execute('''SELECT count,amount,issues,hex(content_sha256) FROM daily_report_part_rows
            JOIN daily_report_part_quality USING(day,source_id) JOIN daily_report_parts USING(day,source_id)
            WHERE day=? AND source_id=?''', (DAY, source_b)).fetchone()
    return count, amount, a_amount, b_row


def confirm_excel(page, confirmations, request, accept, expected_error=None):
    page.evaluate('''request => {
      let button = document.querySelector('#smokePersonalExcelApply');
      if (!button) {
        button = document.createElement('button');
        button.id = 'smokePersonalExcelApply';
        button.type = 'button';
        button.textContent = 'Применить синтетический Excel';
        document.querySelector('#importBackup').closest('section').append(button);
      }
      button.onclick = async () => {
        button.dataset.result = 'pending';
        try {
          const result = await window.__TAURI__.core.invoke('smoke_personal_excel', {
            request, workspaceToken: window.sharedWorkspace.state.workspace_token});
          button.dataset.result = JSON.stringify({result});
        } catch (error) {
          button.dataset.result = JSON.stringify({error: String(error)});
        }
      };
    }''', request)
    trigger = page.locator('#smokePersonalExcelApply')
    before = confirmations.revision()
    trigger.click()
    try:
        dialog, owner = confirmations.find_dialog(PROMPT)
    except AssertionError as error:
        error.add_note(f'Excel Apply IPC response: {trigger.get_attribute("data-result")}')
        raise
    assert confirmations.revision() == before
    confirmations.answer(dialog, owner, PROMPT, 1 if accept else 2)
    expect(trigger).not_to_have_attribute('data-result', 'pending')
    response = json.loads(trigger.get_attribute('data-result'))
    if expected_error:
        assert expected_error in response.get('error', ''), response
        return None
    assert 'result' in response, response
    return response['result']


def review_excel(page, confirmations, file, source, orgs):
    options = {'kind': 'legacy', 'options': {'sheet': 'xl/worksheets/sheet1.xml', 'kind': 'day',
               'start': DAY, 'organizations': orgs, 'periodDates': [DAY],
               'mappings': [{'header_row': 1, 'work_col': 1, 'count_col': 2, 'amount_col': 3}]}}
    request = {'file': file, 'options': options, 'source_id': source}
    before = confirmations.revision()
    reply = page.evaluate('''request => window.__TAURI__.core.invoke('smoke_personal_excel', {
      request, workspaceToken: window.sharedWorkspace.state.workspace_token})''', request)
    assert confirmations.revision() == before
    assert reply['source']['id'] == source and reply['changedCount'] == 1
    request['confirmed'] = {'review_token': reply['reviewToken'], 'acknowledgments': {
        'replacePart': True, 'acceptOtherSource': False, 'acceptQuality': True}}
    return request


def check_personal_excel(page, profile, database, confirmations, sources, orgs):
    a, b = [source_id for _, source_id, _ in sources]
    org = orgs[0]
    workbook(profile / 'a.xlsx', [(org, '15', ''), ('Монтаж', '10', '100'), ('Монтаж', '5', '')])
    workbook(profile / 'b.xlsx', [(org, '0', '60'), ('Монтаж', '', '60')])
    workbook(profile / 'a-replacement.xlsx', [(org, '15', '130'), ('Монтаж', '10', '130'), ('Монтаж', '5', '')])

    request_a = review_excel(page, confirmations, 'a.xlsx', a, orgs)
    assert confirm_excel(page, confirmations, request_a, accept=False) is None
    assert saved_parts(database, a, b) == (None, None, None, None)
    assert confirm_excel(page, confirmations, request_a, accept=True)['changedCount'] == 1
    assert saved_parts(database, a, b) == (15, 100, 100, None)
    request_b = review_excel(page, confirmations, 'b.xlsx', b, orgs)
    assert confirm_excel(page, confirmations, request_b, accept=True)['changedCount'] == 1
    with_b = saved_parts(database, a, b)
    assert with_b[:3] == (15, 160, 100)
    assert with_b[3][:2] == (None, 60) and 'Количество не указано: сумма учтена' in with_b[3][2]
    replacement = review_excel(page, confirmations, 'a-replacement.xlsx', a, orgs)
    assert confirm_excel(page, confirmations, replacement, accept=True)['replacementCount'] == 1
    replaced = saved_parts(database, a, b)
    assert replaced == (15, 190, 130, with_b[3])
    return with_b, replaced
