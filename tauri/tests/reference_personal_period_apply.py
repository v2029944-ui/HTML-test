"""Installed Apply for new periods in the already-confirmed temporary personal v6."""
from contextlib import closing
import json
import sqlite3
from xml.sax.saxutils import escape
from zipfile import ZipFile

from playwright.sync_api import expect

from reference_file_dialogs import OwnedFileDialogs
from reference_personal_excel import saved_parts, workbook
from reference_personal_period_preview import ARCHIVES, PICKER, check_period_reports_and_daily_totals, database_fingerprint


NEW_PERIODS = (
    ('week', '2024-03-04', '2024-03-10', 803, 'Новая работа за неделю'),
    ('month', '2024-04-01', '2024-04-30', 1004, 'Новая работа за месяц'),
)
SAVE_PROMPT = 'Повторно проверить Excel и атомарно сохранить'
# Control values from the synthetic acceptance workbook. Dates are shifted
# outside the archive and other reports in this installed fixture.
BATCH_DATES = (
    ('2024-05-06', '2024-05-12'),
    ('2024-05-13', '2024-05-19'),
    ('2024-05-20', '2024-05-26'),
)
BATCH_COUNTS = (
    ((1.25, .75), (2.5,), (1.5, .5), (1,)),
    ((.5,), (1.25, 2), (3.5,), (.75, 1, 2)),
    ((.25, .5, .75), (2,), (1.25, .75), (3, 1.5)),
)
BATCH_PERIODS = tuple(('week', start, end, total, f'Контрольная работа {i}-1-1')
                      for i, ((start, end), total) in enumerate(zip(BATCH_DATES, (75, 110, 100)), 1))
BATCH_STORED_ROWS = tuple(
    ('week', start, end, count * 10, f'Контрольная работа {week}-{org}-{line}')
    for week, ((start, end), blocks) in enumerate(zip(BATCH_DATES, BATCH_COUNTS), 1)
    for org, rows in enumerate(blocks, 1) for line, count in enumerate(rows, 1)
)


def batch_workbook(book, orgs):
    rows = {}

    def add(row, col, value):
        address = f'{col}{row}'
        cell = (f'<c r="{address}"><v>{value}</v></c>' if isinstance(value, (int, float)) else
                f'<c r="{address}" t="inlineStr"><is><t>{escape(value)}</t></is></c>')
        rows.setdefault(row, []).append(cell)

    def sheet():
        return '<worksheet><sheetData>' + ''.join(
            f'<row r="{n}">{"".join(cells)}</row>' for n, cells in sorted(rows.items())
        ) + '</sheetData></worksheet>'

    add(2, 'A', 'Работа, № по каталогу')
    for week, (cols, blocks) in enumerate(zip(('ABC', 'EFG', 'IJK'), BATCH_COUNTS), 1):
        add(2, cols[1], 'Количество')
        add(2, cols[2], 'На сумму')
        records = []
        for org, (name, counts) in enumerate(zip(orgs, blocks), 1):
            records.append((name, sum(counts)))
            records.extend((f'Контрольная работа {week}-{org}-{line}', count)
                           for line, count in enumerate(counts, 1))
        records.append(('Итого', sum(sum(counts) for counts in blocks)))
        for row, (name, count) in enumerate(records, 3):
            for col, value in zip(cols, (name, count, 10 * count)):
                add(row, col, value)
    with ZipFile(book, 'w') as package:
        package.writestr('xl/worksheets/sheet1.xml', sheet())
        rows.clear()
        for row, org in enumerate((0, 2, 1, 3)):
            add(2 * row + 1, 'A', orgs[org])
            add(2 * row + 2, 'A', f'Услуга только из справочника {org + 1}')
        add(9, 'A', 'Итого')
        package.writestr('xl/worksheets/sheet2.xml', sheet())
        package.writestr('xl/workbook.xml', '<workbook xmlns:r="r"><sheets>'
                         '<sheet name="Лист1" r:id="r1"/><sheet name="работы" r:id="r2"/></sheets></workbook>')
        package.writestr('xl/_rels/workbook.xml.rels', '<Relationships>'
                         '<Relationship Id="r1" Target="worksheets/sheet1.xml" Type="worksheet"/>'
                         '<Relationship Id="r2" Target="worksheets/sheet2.xml" Type="worksheet"/></Relationships>')


def apply_workbooks(profile, orgs):
    from windows_smoke import quality_evidence_xlsx

    for kind, start, end, amount, work in NEW_PERIODS:
        book = profile / f'new-{kind}.xlsx'
        options = {'kind': kind, 'start': start, 'organizations': orgs}
        if kind == 'week':
            workbook(book, [(orgs[0], '1', str(amount)), (work, '1', str(amount))])
            options.update(sheet='xl/worksheets/sheet1.xml', mappings=None)
        else:
            book.write_bytes(quality_evidence_xlsx([
                ['Работа', start, None], [None, 'Количество', 'Сумма'],
                [escape(orgs[0]), 1, amount], [work, 1, amount], ['Итого', 1, amount],
            ]))
            options.update(year=None, sheets=['Проверка источника'], mappings={}, sequential_periods={})
        yield kind, ((start, end, 1),), book, {'source': str(book), 'options': options}, 0
    book = profile / 'three-weeks.xlsx'
    batch_workbook(book, orgs)
    yield 'week', tuple((start, end, rows) for (start, end), rows in zip(BATCH_DATES, (6, 7, 8))), book, {
        'source': str(book), 'options': {'kind': 'week', 'start': BATCH_DATES[0][0],
            'organizations': orgs, 'sheet': 'xl/worksheets/sheet1.xml', 'mappings': None}}, 4


def import_settings(database):
    with closing(sqlite3.connect(database.as_uri() + '?mode=ro', uri=True)) as db:
        settings = json.loads(db.execute("SELECT json FROM kv WHERE name='settings'").fetchone()[0])
    return settings.pop('catalog'), settings


def import_receipts(database):
    with closing(sqlite3.connect(database.as_uri() + '?mode=ro', uri=True)) as db:
        return db.execute('SELECT operation_id,revision,reports,rows,replaced FROM import_receipts ORDER BY operation_id').fetchall()


def check_personal_period_apply(page, profile, database, confirmations, pending):
    from reference_personal_switch_smoke import ROLLBACK, confirm_in_card, ipc, require_fixture_file
    from windows_smoke import api, assert_rejected, invoke, navigate, set_calendar_field, wait_for_text, wait_for_app_state

    orgs = api(page, 'nativeSettingsBootstrap')['org_names']
    books = list(apply_workbooks(profile, orgs))
    dialogs = OwnedFileDialogs(confirmations)
    save = page.locator('#saveImport')

    def open_book(item):
        kind, periods, book, _, _ = item
        start = periods[0][0]
        navigate(page, 'upload')
        page.locator('#unifiedUploadImport').click()
        page.locator('#uploadSourceFile').click()
        page.locator('#excelFile').click()
        hwnd, owner = dialogs.find(PICKER)
        dialogs.open_file_for_preview(hwnd, owner, PICKER, book, profile / (book.stem + '.png'))
        wait_for_text(page, '#excelFileStatus', book.name)
        page.locator('#importType').select_option(kind)
        week = kind == 'week'
        layout = 'legacy' if week else 'daily-wide'
        page.locator(f'#importLayoutChoices [data-layout="{layout}"]').click()
        set_calendar_field(page, 'importWeek' if week else 'importMonth', start if week else start[:7])
        if not week:
            page.locator('#unifiedWideSheetMode').select_option('selected')
            page.locator('#unifiedWideSheet0').check()
        elif len(periods) > 1:
            sheet = page.locator('#sheetSelect')
            sheet.select_option(label='Лист1')
            expect(sheet).to_have_value('xl/worksheets/sheet1.xml')

    def inspect(item, *, replay=False):
        _, periods, _, _, catalog = item
        page.locator('#inspectFile').click()
        wait_for_text(page, '#unifiedImportStatus', 'Проверка завершена.', 90_000)
        review = page.locator('#importPreview')
        for start, end, _ in periods:
            expect(review.get_by_role('row').filter(has=page.get_by_text(start, exact=True))).to_contain_text(end)
        cards = review.locator('.kpi strong')
        report_count = str(len(periods))
        expect(cards.nth(0)).to_have_text(report_count)
        expect(cards.nth(1)).to_have_text(str(sum(rows for _, _, rows in periods)))
        expect(cards.nth(3)).to_have_text('0' if replay else report_count)
        expect(cards.nth(4)).to_have_text(report_count if replay else '0')
        expect(page.locator('#f32ImportSource')).to_be_hidden()
        expect(save).to_be_visible()
        expect(save).to_have_text('Сохранить в личную базу')
        expect(save).to_be_enabled()
        if replay:
            expect(page.locator('#replaceExisting')).to_be_visible()
            expect(page.locator('#replaceExisting')).not_to_be_checked()
            save.click()
            wait_for_text(page, '#unifiedImportStatus', 'Подтвердите найденные замены отчётов.')
        else:
            expect(save).to_be_enabled()
            if catalog:
                expect(review).to_contain_text(f'Услуг в справочнике Excel: {catalog}.')

    def review_command(item):
        kind, periods, _, args, catalog = item
        layout = 'legacy' if kind == 'week' else 'wide'
        preview = invoke(page, f'native_{layout}_import_preview', args)
        assert preview['revision'] == confirmations.revision(), preview
        assert (preview['reportCount'], preview['rowCount'], preview['catalogEntries']) == (
            len(periods), sum(rows for _, _, rows in periods), catalog), preview
        assert preview['conflicts'] == {'new_reports': len(periods), 'replacements': 0, 'cross_type_overlaps': 0}, preview
        quality = preview['quality']
        assert not (quality['issues'] or quality['mismatch_reports'] or quality['relevant_source_issues']), quality
        return f'native_{layout}_import_apply', {**args, 'reviewToken': preview['reviewToken'],
                                                'confirmation': {'replaceExact': False, 'acceptCrossType': False,
                                                                 'acceptQuality': False}}

    def state():
        return confirmations.revision(), database_fingerprint(database), import_receipts(database)

    def answer(accept, expected, before, count=1):
        save.click()
        expected_prompt = f'{SAVE_PROMPT} {count} '
        prompt, owner = confirmations.find_dialog(expected_prompt)
        assert state() == before
        confirmations.answer(prompt, owner, expected_prompt, 1 if accept else 2)
        wait_for_text(page, '#unifiedImportStatus', expected, 90_000)

    before = state()
    open_book(books[0])
    inspect(books[0])
    answer(False, 'Сохранение отменено.', before)
    expect(save).to_be_enabled()
    assert state() == before

    requests = [review_command(item) for item in books]
    navigate(page, 'databases')
    assert ipc(page, 'review_rollback') is True
    confirm_in_card(page, confirmations, pending, ROLLBACK, accept=True)
    marker = require_fixture_file(pending, profile).read_bytes()
    rollback = json.loads(marker)
    assert rollback['version'] == 2
    blocked = state()
    assert (blocked[0], blocked[2]) == (before[0], before[2])
    try:
        for command, args in requests:
            assert_rejected(lambda: invoke(page, command, args), f'{command} accepted pending rollback',
                            'подтверждённое переключение личной базы')
            assert pending.read_bytes() == marker and state() == blocked
    finally:
        assert ipc(page, 'cancel') is True
    assert not pending.exists()
    assert confirmations.revision() == before[0] and import_receipts(database) == before[2]

    for item in books:
        _, expected, _, _, catalog = item
        open_book(item)
        inspect(item)
        command, args = review_command(item)
        before = state()
        count, detail_rows = len(expected), sum(rows for _, _, rows in expected)
        old_catalog, old_settings = import_settings(database)
        if catalog:
            answer(False, 'Сохранение отменено.', before, count)
            assert state() == before and import_settings(database) == (old_catalog, old_settings)
        answer(True, f'Сохранено отчётов: {count}', before, count)
        after = state()
        added = set(after[2]) - set(before[2])
        assert after[0] > before[0] and len(added) == 1 and len(after[2]) == len(before[2]) + 1, (before, after)
        receipt_id, revision, reports, rows, replaced = next(iter(added))
        assert (revision, reports, rows, replaced) == (after[0], count, detail_rows, 0), added
        new_catalog, new_settings = import_settings(database)
        assert new_settings == old_settings
        expected_services = [{'work': f'Услуга только из справочника {i}', 'organization': org}
                             for i, org in enumerate(orgs, 1)] if catalog else []
        assert sorted((entry['organization'], entry['work']) for entry in new_catalog[len(old_catalog):]) == sorted(
            (entry['organization'], entry['work']) for entry in expected_services)
        assert new_catalog[:len(old_catalog)] == old_catalog
        wait_for_app_state(page, f'window.unifiedUI.revision === {revision}', 'New period revision reached WebView2', 90_000)
        # Retry the exact reviewed IPC. A fresh preview calls for separate
        # explicit replacement. The expected receipt proves the form made this write.
        assert invoke(page, command, args) == {'operation_id': receipt_id, 'revision': revision,
                                              'reports': count, 'rows': detail_rows, 'replaced': 0}
        assert state() == after
        inspect(item, replay=True)
        assert state() == after

    return ({
        'cancelBeforeFirstApply': True, 'confirmedPendingRejected': ['week', 'month'],
        'savedAfterCancellingPending': ['week', 'month'], 'replayReturnedSameReceipt': True,
        'newReviewRequiresReplacementConfirmation': True, 'batchReports': 3, 'batchCatalogEntries': 4,
    }, rollback)


def check_reopened_personal_periods(page, database, confirmations, source_ids, imported):
    from windows_smoke import api

    org = api(page, 'nativeSettingsBootstrap')['org_names'][0]
    first_amounts = {name: BATCH_COUNTS[i][0][0] * 10 for i, (_, _, _, _, name) in enumerate(BATCH_PERIODS)}
    check_period_reports_and_daily_totals(page, confirmations.revision(), org, (*ARCHIVES, *NEW_PERIODS, *BATCH_PERIODS),
                                        detail_amounts=first_amounts)
    with closing(sqlite3.connect(database.as_uri() + '?mode=ro', uri=True)) as db:
        saved = db.execute('''SELECT r.period_start,r.period_end,count(x.row_index),sum(x.count),sum(x.amount)
            FROM reports r JOIN report_rows x ON x.report_id=r.id
            WHERE r.report_type='week' AND r.period_start BETWEEN ? AND ?
            GROUP BY r.id ORDER BY r.period_start''', (BATCH_DATES[0][0], BATCH_DATES[-1][0])).fetchall()
    assert saved == [(*dates, rows, count, amount) for dates, rows, count, amount in
                     zip(BATCH_DATES, (6, 7, 8), (7.5, 11, 10), (75, 110, 100))], saved
    parts = saved_parts(database, *source_ids)
    assert parts == imported and parts[:3] == (15, 190, 130), parts
    assert parts[3][:2] == (None, 60) and 'Количество не указано: сумма учтена' in parts[3][2], parts
    return {'archivesAndNewPeriodsOpened': True, 'dailyFallback': False,
            'dailyKnownAmount': 190, 'dailyKnownCount': 15, 'sourceBWarningRetained': True}
