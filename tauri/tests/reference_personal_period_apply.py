"""Installed Apply for new periods in the already-confirmed temporary personal v6."""
from contextlib import closing
import json
import sqlite3
from xml.sax.saxutils import escape

from playwright.sync_api import expect

from reference_file_dialogs import OwnedFileDialogs
from reference_personal_excel import saved_parts, workbook
from reference_personal_period_preview import ARCHIVES, PICKER, check_period_reports_and_daily_totals, database_fingerprint


NEW_PERIODS = (
    ('week', '2024-03-04', '2024-03-10', 803, 'Новая работа за неделю'),
    ('month', '2024-04-01', '2024-04-30', 1004, 'Новая работа за месяц'),
)
SAVE_PROMPT = 'Повторно проверить Excel и атомарно сохранить'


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
        yield kind, start, end, book, {'source': str(book), 'options': options}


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
        kind, start, _, book, _ = item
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

    def inspect(item, *, replay=False):
        _, start, end, _, _ = item
        page.locator('#inspectFile').click()
        wait_for_text(page, '#unifiedImportStatus', 'Проверка завершена.', 90_000)
        review = page.locator('#importPreview')
        expect(review.get_by_role('row').filter(has=page.get_by_text(start, exact=True))).to_contain_text(end)
        cards = review.locator('.kpi strong')
        expect(cards.nth(0)).to_have_text('1')
        expect(cards.nth(1)).to_have_text('1')
        expect(cards.nth(3)).to_have_text('0' if replay else '1')
        expect(cards.nth(4)).to_have_text('1' if replay else '0')
        expect(page.locator('#f32ImportSource')).to_be_hidden()
        expect(save).to_be_visible()
        expect(save).to_have_text('Только предпросмотр' if replay else 'Сохранить в личную базу')
        if replay:
            expect(save).to_be_disabled()
        else:
            expect(save).to_be_enabled()

    def review_command(item):
        kind, _, _, _, args = item
        layout = 'legacy' if kind == 'week' else 'wide'
        preview = invoke(page, f'native_{layout}_import_preview', args)
        assert preview['revision'] == confirmations.revision(), preview
        assert preview['reportCount'] == preview['rowCount'] == 1, preview
        assert preview['conflicts'] == {'new_reports': 1, 'replacements': 0, 'cross_type_overlaps': 0}, preview
        quality = preview['quality']
        assert not (quality['issues'] or quality['mismatch_reports'] or quality['relevant_source_issues']), quality
        return f'native_{layout}_import_apply', {**args, 'reviewToken': preview['reviewToken'],
                                                'confirmation': {'replaceExact': False, 'acceptCrossType': False,
                                                                 'acceptQuality': False}}

    def state():
        return confirmations.revision(), database_fingerprint(database), import_receipts(database)

    def answer(accept, expected, before):
        save.click()
        prompt, owner = confirmations.find_dialog(SAVE_PROMPT)
        assert state() == before
        confirmations.answer(prompt, owner, SAVE_PROMPT, 1 if accept else 2)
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
        open_book(item)
        inspect(item)
        command, args = review_command(item)
        before = state()
        answer(True, 'Сохранено отчётов: 1', before)
        after = state()
        added = set(after[2]) - set(before[2])
        assert after[0] > before[0] and len(added) == 1 and len(after[2]) == len(before[2]) + 1, (before, after)
        receipt_id, revision, reports, rows, replaced = next(iter(added))
        assert (revision, reports, rows, replaced) == (after[0], 1, 1, 0), added
        wait_for_app_state(page, f'window.unifiedUI.revision === {revision}', 'New period revision reached WebView2', 90_000)
        # Retry the exact reviewed IPC. A fresh preview of those same dates is
        # separately read-only. The expected receipt proves the form made this write.
        assert invoke(page, command, args) == {'operation_id': receipt_id, 'revision': revision,
                                              'reports': 1, 'rows': 1, 'replaced': 0}
        assert state() == after
        inspect(item, replay=True)
        assert state() == after

    return ({
        'cancelBeforeFirstApply': True, 'confirmedPendingRejected': ['week', 'month'],
        'savedAfterCancellingPending': ['week', 'month'], 'replayReturnedSameReceipt': True,
        'newReviewAfterApplyReadOnly': True,
    }, rollback)


def check_reopened_personal_periods(page, database, confirmations, source_ids, imported):
    from windows_smoke import api

    org = api(page, 'nativeSettingsBootstrap')['org_names'][0]
    check_period_reports_and_daily_totals(page, confirmations.revision(), org, (*ARCHIVES, *NEW_PERIODS))
    parts = saved_parts(database, *source_ids)
    assert parts == imported and parts[:3] == (15, 190, 130), parts
    assert parts[3][:2] == (None, 60) and 'Количество не указано: сумма учтена' in parts[3][2], parts
    return {'archivesAndNewPeriodsOpened': True, 'dailyFallback': False,
            'dailyKnownAmount': 190, 'dailyKnownCount': 15, 'sourceBWarningRetained': True}
